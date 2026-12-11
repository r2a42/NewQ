//! A cue's file played as slices (QLab's slice markers), each with its own
//! play count, and a level envelope over the file's time.
//!
//! `Plan` is the pure part: where the cue is at a time of its *course* (the
//! seconds of file it has played, every pass of every slice counted, from its
//! in point), how long it is in all, and what a devamp does. The engine and
//! every reader (a cue's sound and its picture) work it out the same way from
//! the same `Leaves`, the passes after which each slice was left, so they and
//! every computer of a show network agree on the pass where a slice ends.
//!
//! `Course` is what a cue's readers share: the plan and the leaves the engine
//! has set. `CourseFeed` runs a reader's decoders along it: one FFmpeg from a
//! slice's start that is read on through the next slices (they follow each
//! other in the file, so the join is the file itself), and a new one only to go
//! back to a slice's start for its next pass, started before it is wanted.
//! Every pass is cut to an exact count of units (samples or frames) taken from
//! the course's whole-time boundaries, so passes never drift.

use super::playback::Children;
use anyhow::Result;
use parking_lot::Mutex;
use std::process::{ChildStdout, Command};
use std::sync::Arc;

/// How far ahead of what is heard (in the cue's seconds) a devamp that moves
/// on to another slice is placed: readers run ahead of what is heard (an
/// audio reader at most `audio::RELEASE_LOOKAHEAD`, 0.8 s, a picture's a few
/// frames), so a slice left any sooner might already have gone round again
/// in one of them. A devamp nearer than this to the end of a pass leaves after
/// the pass after it.
pub const DEVAMP_MARGIN: f64 = 1.0;

/// One slice of the file, in the file's seconds, and how many times it plays
/// (None = until devamped).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slice {
    pub from: f64,
    pub to: f64,
    pub plays: Option<u32>,
}

impl Slice {
    pub fn len(&self) -> f64 {
        (self.to - self.from).max(0.0)
    }
}

/// The slices a cue plays, in order, and what follows the last when it is
/// devamped (`tail_to`: on to the end of the file, a sound's *Devamp plays
/// on*; None = it ends).
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub slices: Vec<Slice>,
    pub tail_to: Option<f64>,
}

/// After how many passes each slice was left (devamped); None = not left.
/// Indexed as `Plan::slices`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leaves(pub Vec<Option<u32>>);

impl Leaves {
    pub fn of(&self, slice: usize) -> Option<u32> {
        self.0.get(slice).copied().flatten()
    }

    pub fn set(&mut self, slice: usize, passes: u32) {
        if self.0.len() <= slice {
            self.0.resize(slice + 1, None);
        }
        self.0[slice] = Some(passes.max(1));
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    /// As the network carries them: `[slice, passes]` for each one left.
    pub fn pairs(&self) -> Vec<[u32; 2]> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.map(|p| [i as u32, p]))
            .collect()
    }

    /// From `pairs` (a slice past `MAX_SLICES` is dropped).
    pub fn from_pairs(pairs: &[[u32; 2]]) -> Leaves {
        let mut l = Leaves::default();
        for [i, p] in pairs {
            if (*i as usize) < MAX_SLICES {
                l.set(*i as usize, *p);
            }
        }
        l
    }
}

/// The most slices a cue plays (markers past it are kept in the file and not played).
pub const MAX_SLICES: usize = 256;

/// Where a cue is on its course.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// The slice, or `slices.len()` for the tail.
    pub slice: usize,
    /// The pass of that slice, from 0.
    pub pass: u32,
    /// The course time the pass began and ends (None: the tail, to the end of the file).
    pub start: f64,
    pub end: Option<f64>,
    /// Seconds into the file.
    pub file: f64,
}

/// What a devamp at a time does (`Plan::devamp`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Devamp {
    /// The slice left and after how many of its passes.
    pub slice: usize,
    pub passes: u32,
    /// The course time it is left at.
    pub at: f64,
}

impl Plan {
    /// The slices between `start` and `out` (the out point, or the file's end)
    /// cut at `markers` (each the end of a slice and that slice's plays, 0 =
    /// until devamped), the last slice playing `last_plays` times (None =
    /// until devamped). Markers outside the slice, out of order, not numbers
    /// or nearer than `MIN_SLICE` to another or to an end are left out: what is
    /// played, whatever the file says. `tail_to` is the end of the file when
    /// the last slice, devamped, plays on to it.
    pub fn new(
        start: f64,
        out: f64,
        markers: &[(f64, u32)],
        last_plays: Option<u32>,
        tail_to: Option<f64>,
    ) -> Plan {
        use super::playback::MIN_SLICE;
        let mut ms: Vec<(f64, u32)> = markers
            .iter()
            .copied()
            .filter(|(at, _)| at.is_finite())
            .collect();
        ms.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut slices = Vec::new();
        let mut from = start;
        for (at, plays) in ms {
            if slices.len() + 1 >= MAX_SLICES {
                break;
            }
            if at - from < MIN_SLICE || out - at < MIN_SLICE {
                continue;
            }
            slices.push(Slice {
                from,
                to: at,
                plays: (plays > 0).then_some(plays),
            });
            from = at;
        }
        slices.push(Slice {
            from,
            to: out.max(from),
            plays: last_plays.map(|n| n.max(1)),
        });
        // Played on to only from a last slice that loops until devamped.
        let tail_to =
            tail_to.filter(|t| slices.last().is_some_and(|s| s.plays.is_none()) && *t - out > 0.05);
        Plan { slices, tail_to }
    }

    /// How many passes slice `i` makes, with `leaves`; None = until devamped.
    pub fn passes(&self, i: usize, leaves: &Leaves) -> Option<u32> {
        let s = self.slices.get(i)?;
        match (s.plays, leaves.of(i)) {
            (Some(n), Some(l)) => Some(n.min(l)),
            (n, l) => n.or(l),
        }
    }

    /// Whether the tail plays: the last slice was devamped and there is one.
    fn tail_plays(&self, leaves: &Leaves) -> bool {
        self.tail_to.is_some() && leaves.of(self.slices.len() - 1).is_some()
    }

    fn tail_len(&self) -> f64 {
        let last = self.slices.last().map_or(0.0, |s| s.to);
        self.tail_to.map_or(0.0, |t| (t - last).max(0.0))
    }

    /// The whole course's length, None while a slice loops until devamped.
    pub fn total(&self, leaves: &Leaves) -> Option<f64> {
        let mut t = 0.0;
        for (i, s) in self.slices.iter().enumerate() {
            t += s.len() * f64::from(self.passes(i, leaves)?);
        }
        if self.tail_plays(leaves) {
            t += self.tail_len();
        }
        Some(t)
    }

    /// Where the cue is `t` seconds into its course; None past its end.
    pub fn at(&self, t: f64, leaves: &Leaves) -> Option<Place> {
        let t = if t.is_finite() { t.max(0.0) } else { 0.0 };
        let mut begin = 0.0;
        for (i, s) in self.slices.iter().enumerate() {
            let len = s.len();
            let passes = self.passes(i, leaves);
            let span = passes.map(|n| len * f64::from(n));
            if span.is_none_or(|span| t < begin + span) {
                if len <= 0.0 {
                    return None;
                }
                let k = ((t - begin) / len).floor().max(0.0);
                let k = match passes {
                    Some(n) => k.min(f64::from(n - 1)),
                    None => k,
                };
                let start = begin + k * len;
                return Some(Place {
                    slice: i,
                    pass: k as u32,
                    start,
                    end: Some(start + len),
                    file: s.from + (t - start).clamp(0.0, len),
                });
            }
            begin += span.unwrap_or(0.0);
        }
        if self.tail_plays(leaves) && t < begin + self.tail_len() {
            let from = self.slices.last().map_or(0.0, |s| s.to);
            return Some(Place {
                slice: self.slices.len(),
                pass: 0,
                start: begin,
                end: None,
                file: from + (t - begin),
            });
        }
        None
    }

    /// The place after the pass at `p`; None when the course ends there.
    pub fn after(&self, p: &Place, leaves: &Leaves) -> Option<Place> {
        let end = p.end?;
        if p.slice >= self.slices.len() {
            return None;
        }
        let s = self.slices[p.slice];
        if self.passes(p.slice, leaves).is_none_or(|n| p.pass + 1 < n) {
            return Some(Place {
                slice: p.slice,
                pass: p.pass + 1,
                start: end,
                end: Some(end + s.len()),
                file: s.from,
            });
        }
        if let Some(n) = self.slices.get(p.slice + 1) {
            return Some(Place {
                slice: p.slice + 1,
                pass: 0,
                start: end,
                end: Some(end + n.len()),
                file: n.from,
            });
        }
        self.tail_plays(leaves).then_some(Place {
            slice: self.slices.len(),
            pass: 0,
            start: end,
            end: None,
            file: s.to,
        })
    }

    /// A devamp `t` seconds into the course acts on the slice playing then:
    /// it stops going round and the cue goes on to the next slice (or ends,
    /// or plays on, after the last). `margin` (course seconds) is how far
    /// ahead readers may be, and only picks which of that slice's passes is
    /// its last: the one that has begun by `t + margin`. Ending the cue needs
    /// no margin (the engine ends it, as a devamp of a plain loop does). None
    /// when the slice playing doesn't go round again (an intro, a count's
    /// last pass, or its last pass within the margin): a devamp then does
    /// nothing, to it or to any slice after it.
    pub fn devamp(&self, t: f64, margin: f64, leaves: &Leaves) -> Option<Devamp> {
        let now = self.at(t, leaves)?;
        let last = self.slices.len() - 1;
        if now.slice > last {
            return None;
        }
        let count = self.passes(now.slice, leaves);
        if count.is_some_and(|n| now.pass + 1 >= n) {
            return None;
        }
        let p = if now.slice == last && self.tail_to.is_none() {
            now
        } else {
            self.at(t + margin.max(0.0), leaves)?
        };
        if p.slice != now.slice || count.is_some_and(|n| p.pass + 1 >= n) {
            return None;
        }
        Some(Devamp {
            slice: p.slice,
            passes: p.pass + 1,
            at: p.end?,
        })
    }
}

/// What a cue's readers share: its plan and the leaves the engine sets.
#[derive(Debug)]
pub struct Course {
    pub plan: Plan,
    leaves: Mutex<Leaves>,
}

impl Course {
    pub fn new(plan: Plan, leaves: Leaves) -> Arc<Course> {
        Arc::new(Course {
            plan,
            leaves: Mutex::new(leaves),
        })
    }

    pub fn leaves(&self) -> Leaves {
        self.leaves.lock().clone()
    }

    /// A devamp at course time `t` (see `Plan::devamp`), set for the readers.
    pub fn devamp(&self, t: f64, margin: f64) -> Option<Devamp> {
        let mut l = self.leaves.lock();
        let d = self.plan.devamp(t, margin, &l)?;
        l.set(d.slice, d.passes);
        Some(d)
    }

    /// Take the primary's record (the network's) in place of this one's
    /// where they differ: the primary's is the course. True when it changed.
    pub fn take_leaves(&self, from: &Leaves) -> bool {
        let mut l = self.leaves.lock();
        let n = l.0.len().max(from.0.len());
        let differ = (0..n).any(|i| l.of(i) != from.of(i));
        if differ {
            *l = from.clone();
        }
        differ
    }

    /// Where course time `t` falls with `leaves` in place of this one's.
    pub fn at_with(&self, t: f64, leaves: &Leaves) -> Option<Place> {
        self.plan.at(t, leaves)
    }

    pub fn total(&self) -> Option<f64> {
        self.plan.total(&self.leaves.lock())
    }

    /// Whether its end was set by a devamp of a last slice that would go
    /// round for ever with nothing after it: the engine ends it there (a
    /// reader may have gone round already). Any other course ends by itself.
    pub fn ends_by_devamp(&self) -> bool {
        // (A counted last slice devamped too: its devamp takes no margin
        // either, so a reader may be a pass on, `Plan::devamp`.)
        let last = self.plan.slices.len() - 1;
        self.plan.tail_to.is_none() && self.leaves.lock().of(last).is_some()
    }

    pub fn at(&self, t: f64) -> Option<Place> {
        self.plan.at(t, &self.leaves.lock())
    }
}

/// FFmpeg's input options to decode from `from` seconds into the file, to
/// the microsecond (a slice's start is a sample, not a millisecond).
pub fn seek_args(from: f64) -> Vec<String> {
    if from > 0.0 {
        vec!["-ss".into(), format!("{from:.6}")]
    } else {
        Vec::new()
    }
}

/// Units (samples or frames) before course time `t`, at `per_sec` a second.
pub fn units(t: f64, per_sec: f64) -> u64 {
    (t * per_sec).round().max(0.0) as u64
}

/// One decoder of a `CourseFeed`: where in the file it began and how many
/// units of it have been read.
struct Decoder {
    id: u64,
    out: ChildStdout,
    from: f64,
    read: u64,
}

/// A reader's decoders along a `Course` (see the module's words). The reader
/// asks `left_in_pass` how many units the pass has still, reads them from
/// `stdout` (counting each with `took`), and calls `next_pass` at the end of
/// each; it calls `prefetch` along the way.
pub struct CourseFeed {
    children: Children,
    error: Arc<Mutex<Option<String>>>,
    make: Box<dyn Fn(f64) -> Command + Send>,
    course: Arc<Course>,
    per_sec: f64,
    place: Place,
    /// Units of the course read, counted from its start.
    at: u64,
    current: Option<Decoder>,
    /// The current decoder came to its end.
    dry: bool,
    /// A decoder started for the next pass (a slice going round), and the
    /// place it is for.
    next: Option<(Decoder, Place)>,
    /// Units the pass had when it was begun, and those of them decoded so far.
    whole: Option<u64>,
    decoded: u64,
    /// The next pass's decoder was asked for in this pass (once a pass, even
    /// when it couldn't be started).
    asked: bool,
}

/// What `CourseFeed::step` found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A unit was read from the decoder.
    Read,
    /// The pass's decoder ended early: this unit is the last one held (a
    /// picture stays; a sound is silent).
    Held,
    /// The course has ended.
    End,
}

impl CourseFeed {
    /// Start reading `course` from course time `t`: `make(from)` builds the
    /// FFmpeg that decodes the file from `from` seconds on, `per_sec` units
    /// a course second. Fails when the course has ended by then.
    pub fn start(
        children: &Children,
        error: &Arc<Mutex<Option<String>>>,
        course: Arc<Course>,
        t: f64,
        per_sec: f64,
        make: impl Fn(f64) -> Command + Send + 'static,
    ) -> Result<CourseFeed> {
        let place = course
            .at(t)
            .ok_or_else(|| anyhow::anyhow!("the cue's slices have all played"))?;
        let mut feed = CourseFeed {
            children: children.clone(),
            error: error.clone(),
            make: Box::new(make),
            course,
            per_sec,
            place,
            at: units(t, per_sec),
            current: None,
            dry: false,
            next: None,
            whole: None,
            decoded: 0,
            asked: false,
        };
        feed.whole = feed.left_in_pass();
        feed.current = Some(feed.spawn(place.file)?);
        Ok(feed)
    }

    fn spawn(&self, from: f64) -> Result<Decoder> {
        let (id, out) = self.children.spawn(&mut (self.make)(from), &self.error)?;
        Ok(Decoder {
            id,
            out,
            from,
            read: 0,
        })
    }

    /// Units left in the pass being read (None: the tail, read to the end).
    pub fn left_in_pass(&self) -> Option<u64> {
        let end = self.place.end?;
        Some(units(end, self.per_sec).saturating_sub(self.at))
    }

    /// The current decoder's output; None once it has ended (what is left of
    /// the pass is then silence, or the last picture held).
    pub fn stdout(&mut self) -> Option<&mut ChildStdout> {
        if self.dry {
            return None;
        }
        self.current.as_mut().map(|d| &mut d.out)
    }

    /// The current decoder ended.
    pub fn ran_dry(&mut self) {
        self.dry = true;
    }

    /// One unit of the pass was read (`decoded`: from the decoder, not padding).
    pub fn took(&mut self, decoded: bool) {
        self.at += 1;
        if decoded && let Some(d) = &mut self.current {
            d.read += 1;
        }
    }

    /// Seconds into the file of the next unit the decoder gives.
    pub fn file_now(&self) -> f64 {
        self.current
            .as_ref()
            .map_or(self.place.file, |d| d.from + d.read as f64 / self.per_sec)
    }

    /// Start the decoder for the next pass now if it goes back to a slice's
    /// start, so `next_pass` has nothing to wait for.
    pub fn prefetch(&mut self) {
        if self.next.is_some() || self.asked {
            return;
        }
        self.asked = true;
        let leaves = self.course.leaves();
        if let Some(n) = self.course.plan.after(&self.place, &leaves)
            && self.goes_back(&n)
        {
            match self.spawn(n.file) {
                Ok(d) => self.next = Some((d, n)),
                Err(e) => self.said(&e),
            }
        }
    }

    /// A decoder that couldn't be started, said as the cue's error (but not
    /// one refused because the player is closing).
    fn said(&self, e: &anyhow::Error) {
        let words = format!("{e:#}");
        if !words.contains("player closed") {
            *self.error.lock() = Some(format!("a slice's decoder couldn't be started: {words}"));
        }
    }

    /// Whether the pass at `n` needs a decoder of its own: it goes back in
    /// the file, or the current one has ended.
    fn goes_back(&self, n: &Place) -> bool {
        n.slice == self.place.slice || self.dry || self.current.is_none()
    }

    /// Move on to the next pass: None when the course has ended, else
    /// whether the pass is read from another decoder (what was read ahead
    /// of the last one is then not this pass's). A decoder started for a pass
    /// that isn't next after all (a devamp came after it was started) is let go.
    pub fn next_pass(&mut self) -> Option<bool> {
        let leaves = self.course.leaves();
        let n = self.course.plan.after(&self.place, &leaves)?;
        let ready = self.next.take();
        let switched = self.goes_back(&n);
        if switched {
            if let Some(d) = self.current.take() {
                self.children.release(d.id);
            }
            self.current = match ready {
                Some((d, p)) if p.slice == n.slice && p.pass == n.pass => Some(d),
                other => {
                    if let Some((d, _)) = other {
                        self.children.release(d.id);
                    }
                    match self.spawn(n.file) {
                        Ok(d) => Some(d),
                        Err(e) => {
                            self.said(&e);
                            None
                        }
                    }
                }
            };
            self.dry = self.current.is_none();
        } else if let Some((d, _)) = ready {
            // Going on through the file after all: the same decoder goes on.
            self.children.release(d.id);
        }
        // The pass begins where the course says, whatever the rounding of the last.
        self.at = units(n.start, self.per_sec);
        self.place = n;
        self.whole = self.left_in_pass();
        self.decoded = 0;
        self.asked = false;
        Some(switched)
    }

    /// The next unit of the course: `read` reads it from the decoder's output
    /// (false when that has ended). Moves on to the next pass at the end of
    /// one and starts the decoder after it half way through. A pass that
    /// decoded nothing at all ends the course, rather than going round in
    /// silence for ever.
    pub fn step(&mut self, read: &mut dyn FnMut(&mut ChildStdout) -> bool) -> Step {
        loop {
            let left = self.left_in_pass();
            if left == Some(0) {
                if self.decoded == 0 && self.whole.is_some_and(|w| w > 0) {
                    return Step::End;
                }
                if self.next_pass().is_none() {
                    return Step::End;
                }
                continue;
            }
            if let (Some(w), Some(l)) = (self.whole, left)
                && l * 2 <= w
            {
                self.prefetch();
            }
            let ok = match self.stdout() {
                Some(out) => read(out),
                None => false,
            };
            if ok {
                self.took(true);
                self.decoded += 1;
                return Step::Read;
            }
            self.ran_dry();
            if left.is_none() {
                return Step::End;
            }
            self.took(false);
            return Step::Held;
        }
    }
}

impl Drop for CourseFeed {
    fn drop(&mut self) {
        // Ended before their pipes are closed: one still decoding past the
        // course's end would otherwise say "Error muxing a packet" as the
        // cue's error.
        let (current, next) = (self.current.take(), self.next.take());
        for d in current.iter().chain(next.iter().map(|(d, _)| d)) {
            self.children.release(d.id);
        }
    }
}

/// A cue's level envelope (`show::MediaCue::envelope`, dB over the file's
/// seconds) as a gain at a time; flat at the first point before it and the
/// last after it, eased between them in dB, silent at `show::MIN_DB`.
#[derive(Clone, Debug, PartialEq)]
pub struct Envelope(crate::show::Animated);

impl Envelope {
    pub fn new(keys: &[crate::show::Keyframe]) -> Option<Envelope> {
        // (Kept to the editor's range: a file edited by hand can't make +200 dB.)
        let mut keys: Vec<crate::show::Keyframe> = keys
            .iter()
            .copied()
            .filter(|k| k.t.is_finite() && k.v.is_finite())
            .map(|k| crate::show::Keyframe {
                v: k.v.min(crate::show::ENVELOPE_MAX_DB),
                ..k
            })
            .collect();
        if keys.is_empty() {
            return None;
        }
        keys.sort_by(|a, b| a.t.total_cmp(&b.t));
        Some(Envelope(crate::show::Animated { value: 0.0, keys }))
    }

    /// The level, dB, at `t` seconds into the file.
    pub fn db(&self, t: f64) -> f32 {
        self.0.at(t)
    }

    /// The gain at `t` seconds into the file.
    pub fn gain(&self, t: f64) -> f32 {
        crate::show::db_to_gain(self.db(t))
    }
}

#[cfg(test)]
#[path = "slices_tests.rs"]
mod tests;
