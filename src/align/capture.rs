//! The capture sequencer: shows each projector's patterns in turn (the
//! others black) and grabs a camera frame after each, never on a fixed sleep
//! alone: after a picture is up (the displays say it has reached their
//! monitors) it waits for the camera's frame to *change*, then for the
//! latency allowance, then takes the first frame that began after that.
//!
//! - A projector whose white makes no change in the camera within
//!   `Timing::first_wait` is one the camera can't see: it is named, its
//!   other patterns are skipped, and the rest carry on.
//! - Stripes too fine for the camera look the same as their inverse: when an
//!   inverse makes no change within `Timing::stripe_wait`, the finer stripes
//!   of that axis are skipped (the decode stops at the coarser ones anyway).
//! - Cancelling, or finishing, puts the displays back as they were
//!   (`Displays::restore`); nothing of the show is touched meanwhile.
//!
//! Pure: driven by `step` with a clock, a camera and displays the caller
//! owns (the app's, or a test's fakes).

use super::Frame;
use super::decode::Captures;
use super::patterns::{Pattern, sequence};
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
    /// Whether what was last asked for has reached the monitors.
    fn shown(&self) -> bool;
    /// Put every display back as it was.
    fn restore(&mut self);
}

/// How long to wait, and for what.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    /// After the camera's picture changes, how long more before a frame is
    /// taken (the camera's and projector's own delay, auto exposure).
    pub latency: Duration,
    /// How long a projector's white may take to change the camera's picture
    /// before the projector is taken as unseen.
    pub first_wait: Duration,
    /// How long other pictures may take to change it before they are taken
    /// as they are (too fine stripes look the same as their inverse).
    pub stripe_wait: Duration,
    /// A pixel has changed when it moved by more than this many levels.
    pub noise: u8,
    /// How long without a new frame from the camera before the capture
    /// stops (`Capture::stalled`) instead of waiting for ever.
    pub camera_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            latency: Duration::from_millis(200),
            first_wait: Duration::from_secs(4),
            stripe_wait: Duration::from_millis(1500),
            noise: 16,
            camera_wait: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    NotStarted,
    /// Asked the displays; waiting for them to say it is up.
    Showing,
    /// Up since `since`; waiting for the camera's picture to change.
    Changing {
        since: Instant,
    },
    /// Changed (or waited long enough); waiting until `until`, then for a
    /// frame newer than the one seen at `until` (`after`).
    Settling {
        until: Instant,
        after: Option<u64>,
        changed: bool,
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
    /// The frame taken for the last picture.
    reference: Option<Frame>,
    /// How much of the camera's picture changed for the current display's
    /// white (sets how much a stripe picture must change).
    white_changed: f32,
    pub captures: Vec<Captures>,
    pub unseen: Vec<bool>,
    /// The camera sent no new frame for `Timing::camera_wait`: stopped, the
    /// displays put back.
    pub stalled: bool,
}

impl Capture {
    /// A capture of displays of `sizes` pixels (named `names`).
    pub fn new(sizes: Vec<(u32, u32)>, names: Vec<String>, timing: Timing) -> Capture {
        let mut todo = Vec::new();
        for (d, size) in sizes.iter().enumerate() {
            todo.extend(sequence(*size).into_iter().map(|p| (d, p)));
        }
        let n = sizes.len();
        Capture {
            sizes,
            names,
            timing,
            todo,
            at: 0,
            phase: Phase::NotStarted,
            reference: None,
            white_changed: 0.0,
            captures: vec![Captures::default(); n],
            unseen: vec![false; n],
            stalled: false,
        }
    }

    pub fn is_over(&self) -> bool {
        matches!(self.phase, Phase::Finished | Phase::Cancelled)
    }

    pub fn finished(&self) -> bool {
        self.phase == Phase::Finished
    }

    /// Stop, and put the displays back.
    pub fn cancel(&mut self, displays: &mut dyn Displays) {
        if !self.is_over() {
            displays.restore();
            self.phase = Phase::Cancelled;
        }
    }

    fn progress(&self) -> Progress {
        let of = self.todo.len();
        let words = match self.phase {
            Phase::Finished => "Captured.".into(),
            Phase::Cancelled if self.stalled => {
                "The camera stopped sending pictures: the displays are back as they were.".into()
            }
            Phase::Cancelled => "Cancelled: the displays are back as they were.".into(),
            _ => match self.todo.get(self.at) {
                Some((d, p)) => format!(
                    "{}: {}",
                    self.names.get(*d).map_or("A display", |n| n.as_str()),
                    p.words(self.sizes[*d])
                ),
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
    fn ask(&mut self, displays: &mut dyn Displays) {
        match self.todo.get(self.at) {
            Some((d, p)) => {
                displays.show(*d, *p);
                self.phase = Phase::Showing;
            }
            None => {
                displays.restore();
                self.phase = Phase::Finished;
            }
        }
    }

    /// Move on past the current picture, skipping what `skip` says.
    fn next(&mut self, displays: &mut dyn Displays, skip: impl Fn(&(usize, Pattern)) -> bool) {
        self.at += 1;
        while self.todo.get(self.at).is_some_and(&skip) {
            self.at += 1;
        }
        self.ask(displays);
    }

    /// Go on as far as `now` allows. Call it often (each pass of the app's
    /// loop, or a test's tick).
    pub fn step(
        &mut self,
        now: Instant,
        camera: &dyn Camera,
        displays: &mut dyn Displays,
    ) -> Progress {
        if self.phase == Phase::NotStarted {
            self.ask(displays);
            return self.progress();
        }
        // A few transitions can happen in one step.
        for _ in 0..4 {
            match self.phase {
                Phase::NotStarted | Phase::Finished | Phase::Cancelled => break,
                Phase::Showing => {
                    if !displays.shown() {
                        break;
                    }
                    self.phase = Phase::Changing { since: now };
                }
                Phase::Changing { since } => {
                    let Some((d, p)) = self.todo.get(self.at).copied() else {
                        self.ask(displays);
                        continue;
                    };
                    let changed = match (camera.latest(), &self.reference) {
                        // The first picture has nothing to change from.
                        (_, None) => true,
                        (Some((_, f)), Some(r)) => {
                            let share = f.changed_share(r, self.timing.noise);
                            let need = if p == Pattern::White {
                                0.002
                            } else {
                                (0.25 * self.white_changed).max(0.001)
                            };
                            share >= need
                        }
                        _ => false,
                    };
                    let wait = if p == Pattern::White {
                        self.timing.first_wait
                    } else {
                        self.timing.stripe_wait
                    };
                    if changed {
                        self.phase = Phase::Settling {
                            until: now + self.timing.latency,
                            after: None,
                            changed: true,
                        };
                    } else if now >= since + wait {
                        if p == Pattern::White {
                            // Never seen: skip the rest of this display.
                            self.unseen[d] = true;
                            self.next(displays, |t| t.0 == d);
                            break;
                        }
                        self.phase = Phase::Settling {
                            until: now + self.timing.latency,
                            after: None,
                            changed: false,
                        };
                    } else {
                        break;
                    }
                }
                Phase::Settling {
                    until,
                    after,
                    changed,
                } => {
                    if now < until {
                        break;
                    }
                    let latest = camera.latest();
                    let Some(after) = after else {
                        self.phase = Phase::Settling {
                            until,
                            after: Some(latest.as_ref().map_or(0, |(n, _)| *n)),
                            changed,
                        };
                        continue;
                    };
                    let Some((n, frame)) = latest.filter(|(n, _)| *n > after) else {
                        if now >= until + self.timing.camera_wait {
                            displays.restore();
                            self.stalled = true;
                            self.phase = Phase::Cancelled;
                        }
                        break;
                    };
                    let _ = n;
                    let (d, p) = self.todo[self.at];
                    if p == Pattern::White {
                        self.white_changed = self
                            .reference
                            .as_ref()
                            .map_or(1.0, |r| frame.changed_share(r, self.timing.noise));
                    }
                    self.captures[d].frames.insert(p, frame.clone());
                    self.reference = Some(frame);
                    // An inverse that changed nothing: its stripes are too
                    // fine to see, and so are the finer ones of that axis.
                    match p {
                        Pattern::Stripes {
                            axis,
                            inverse: true,
                            ..
                        } if !changed => self.next(displays, |t| {
                            t.0 == d && matches!(t.1, Pattern::Stripes { axis: a, .. } if a == axis)
                        }),
                        _ => self.next(displays, |_| false),
                    }
                }
            }
        }
        self.progress()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What the fake displays were asked, shared with the fake camera.
    #[derive(Default)]
    struct Shared {
        /// The current picture: (display, pattern), None when restored.
        showing: Option<(usize, Pattern)>,
        /// How many frames until what is shown is up on the monitors.
        upload: u32,
        asked: Vec<(usize, Pattern)>,
        restored: u32,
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
            self.0.borrow().upload == 0
        }
        fn restore(&mut self) {
            let mut s = self.0.borrow_mut();
            s.showing = None;
            s.restored += 1;
        }
    }

    /// A camera that sees what was shown `latency` frames ago, as a small
    /// flat frame whose level names the picture; display `blind` is never
    /// seen, and stripes from bit `blur_from` on look grey.
    struct FakeCamera {
        seen: Vec<Option<(usize, Pattern)>>,
        latency: usize,
        blind: Option<usize>,
        blur_from: u8,
    }

    fn level(p: Option<(usize, Pattern)>, blind: Option<usize>, blur_from: u8) -> u8 {
        match p {
            None => 0,
            Some((d, _)) if Some(d) == blind => 0,
            Some((_, Pattern::Black)) => 0,
            Some((d, Pattern::White)) => 200 + d as u8,
            Some((_, Pattern::Stripes { bit, .. })) if bit >= blur_from => 100,
            Some((d, Pattern::Stripes { axis, bit, inverse })) => {
                (10 + d * 70) as u8
                    + bit * 2
                    + inverse as u8 * 40
                    + (axis == super::super::patterns::Axis::Rows) as u8
            }
        }
    }

    impl FakeCamera {
        fn tick(&mut self, now: Option<(usize, Pattern)>) {
            self.seen.push(now);
        }
    }

    impl Camera for FakeCamera {
        fn latest(&self) -> Option<(u64, Frame)> {
            let n = self.seen.len();
            if n == 0 {
                return None;
            }
            let shown = self.seen[n.saturating_sub(1 + self.latency)];
            Some((
                n as u64,
                Frame::flat(8, 8, level(shown, self.blind, self.blur_from)),
            ))
        }
    }

    /// Run a capture of `sizes` with the fakes, a frame every 33 ms, until
    /// it is over or `stop_after` steps; returns the capture and the shared
    /// state.
    fn run(
        sizes: Vec<(u32, u32)>,
        latency: usize,
        blind: Option<usize>,
        blur_from: u8,
        stop_after: Option<usize>,
    ) -> (Capture, Rc<RefCell<Shared>>, Vec<Progress>) {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let mut displays = FakeDisplays(shared.clone());
        let mut camera = FakeCamera {
            seen: Vec::new(),
            latency,
            blind,
            blur_from,
        };
        let names = (0..sizes.len())
            .map(|i| format!("Display {}", i + 1))
            .collect();
        let mut c = Capture::new(sizes, names, Timing::default());
        let start = Instant::now();
        let mut log = Vec::new();
        for tick in 0..20_000u32 {
            let now = start + Duration::from_millis(33 * tick as u64);
            {
                let mut s = shared.borrow_mut();
                s.upload = s.upload.saturating_sub(1);
            }
            let showing = shared.borrow().showing;
            camera.tick(showing);
            log.push(c.step(now, &camera, &mut displays));
            if stop_after == Some(tick as usize) {
                c.cancel(&mut displays);
            }
            if c.is_over() {
                break;
            }
        }
        (c, shared, log)
    }

    #[test]
    fn each_frame_taken_is_of_its_own_picture_after_the_camera_caught_up() {
        // A camera 5 frames behind: a frame taken on a timer would be of the
        // picture before.
        let (c, shared, _) = run(vec![(64, 32), (32, 16)], 5, None, 99, None);
        assert!(c.finished());
        assert_eq!(shared.borrow().restored, 1, "put back once, at the end");
        assert!(shared.borrow().showing.is_none());
        for (d, size) in [(0usize, (64u32, 32u32)), (1, (32, 16))] {
            let seq = sequence(size);
            assert_eq!(c.captures[d].frames.len(), seq.len(), "display {d}");
            for p in seq {
                let f = &c.captures[d].frames[&p];
                assert_eq!(
                    f.at(0, 0),
                    level(Some((d, p)), None, 99),
                    "display {d} {p:?}"
                );
            }
        }
        assert_eq!(c.unseen, vec![false, false]);
    }

    #[test]
    fn a_projector_the_camera_cant_see_is_named_and_skipped() {
        let (c, shared, _) = run(vec![(64, 32), (64, 32), (64, 32)], 1, Some(1), 99, None);
        assert!(c.finished());
        assert_eq!(c.unseen, vec![false, true, false]);
        assert!(!c.captures[1].frames.contains_key(&Pattern::White));
        assert!(c.captures[1].frames.len() <= 1, "its black at most");
        assert_eq!(c.captures[2].frames.len(), sequence((64, 32)).len());
        // Display 2 was shown its white and nothing more.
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
        let (c, _, _) = run(vec![(1024, 1024)], 1, None, 6, None);
        assert!(c.finished());
        let f = &c.captures[0].frames;
        use super::super::patterns::Axis;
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

    /// A camera that stops sending frames: the capture stops after
    /// `camera_wait`, says so, and puts the displays back.
    #[test]
    fn a_camera_that_stops_sending_stops_the_capture_and_puts_the_displays_back() {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let mut displays = FakeDisplays(shared.clone());
        // One frame, then nothing new.
        let camera = FakeCamera {
            seen: vec![None],
            latency: 0,
            blind: None,
            blur_from: 99,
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
        assert!(c.stalled && c.is_over() && !c.finished());
        assert_eq!(shared.borrow().restored, 1);
        assert!(shared.borrow().showing.is_none());
        let p = last.unwrap();
        assert!(
            p.cancelled && p.words.contains("stopped sending"),
            "{}",
            p.words
        );
    }

    #[test]
    fn cancelling_stops_at_once_and_puts_the_displays_back() {
        let (c, shared, log) = run(vec![(64, 32), (64, 32)], 1, None, 99, Some(40));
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
            seen: vec![None],
            latency: 0,
            blind: None,
            blur_from: 99,
        };
        let p = c.step(Instant::now(), &camera, &mut displays);
        assert!(p.cancelled);
        assert_eq!(shared.borrow().asked.len(), asked);
        assert_eq!(shared.borrow().restored, 1);
    }
}
