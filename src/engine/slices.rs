//! A cue playing as slices (`media::slices`): its course in the cue's time,
//! and a devamp that moves it on to the next slice.
//!
//! The course's time is the file's seconds played from the in point, every
//! pass counted; the cue's time is that at its speed (steady, or keyframed:
//! `ActiveCue::speed`), from its lead-in. A devamp is worked out from the
//! cue's time when it is done, which on every computer of a show network is
//! the command's shared time, so all of them leave the slice after the same
//! pass; the readers are told through the course they share.

use super::{ActiveCue, ActiveKind, Engine};
use crate::media::slices::{Course, DEVAMP_MARGIN, Leaves, Place};
use std::sync::Arc;

/// A cue playing along a course of slices: the course its readers share and
/// its steady speed (a keyframed one is `ActiveCue::speed`, and this is 1).
#[derive(Clone, Debug)]
pub struct CourseNow {
    pub course: Arc<Course>,
    pub rate: f64,
}

impl ActiveCue {
    /// The course time at the cue's time `t`.
    pub fn course_time_at(&self, t: f64) -> Option<f64> {
        let c = self.course.as_ref()?;
        Some(match &self.speed {
            Some(map) => map.media_at(t) - map.media_at(self.lead),
            None => (t - self.lead) * c.rate,
        })
    }

    /// The cue's time at course time `t`.
    pub fn cue_time_of(&self, t: f64) -> Option<f64> {
        let c = self.course.as_ref()?;
        Some(match &self.speed {
            Some(map) => map.time_for(map.media_at(self.lead) + t),
            None => self.lead + t / c.rate.max(1e-6),
        })
    }

    /// Where it is on its course now: slice, pass and place in the file.
    pub fn slice_place(&self) -> Option<Place> {
        let t = self.course_time_at(self.elapsed)?;
        self.course.as_ref()?.course.at(t)
    }

    /// The slices it has left, as the network carries them.
    pub fn slices_left(&self) -> Vec<[u32; 2]> {
        self.course
            .as_ref()
            .map(|c| c.course.leaves().pairs())
            .unwrap_or_default()
    }

    /// Its length in the cue's time now that its course says (None while a
    /// slice goes round until devamped).
    fn course_duration(&self) -> Option<Option<f64>> {
        let c = self.course.as_ref()?;
        Some(c.course.total().and_then(|t| self.cue_time_of(t)))
    }
}

impl Engine {
    /// A devamp of a cue playing as slices; None when it isn't one. Some(true)
    /// when it went on (or will end) at the end of a pass.
    pub(super) fn devamp_course(a: &mut ActiveCue) -> Option<bool> {
        let c = a.course.clone()?;
        let now = a.course_time_at(a.elapsed)?;
        let ahead = a.course_time_at(a.elapsed + DEVAMP_MARGIN)? - now;
        let Some(d) = c.course.devamp(now, ahead) else {
            return Some(false);
        };
        if let Some(total) = a.course_duration() {
            a.duration = total;
        }
        log::debug!(
            "devamp: slice {} leaves after pass {} ({:.3} s of its course)",
            d.slice + 1,
            d.passes,
            d.at
        );
        Some(true)
    }

    /// The slices instance `instance` has left (none if it plays no course):
    /// what its decoders started again (a seek, a file arriving, a timeline's
    /// jump) must follow.
    pub(super) fn leaves_of(&self, instance: u64) -> Leaves {
        self.active
            .iter()
            .find(|a| a.instance == instance)
            .and_then(|a| a.course.as_ref())
            .map(|c| c.course.leaves())
            .unwrap_or_default()
    }

    /// Take the slices a cue has left on the primary (`net::play::CueNow`)
    /// into its course here: a devamp missed, or a cue started part way.
    pub(super) fn take_slices_left(&mut self, instance: u64, left: &[[u32; 2]]) {
        if left.is_empty() {
            return;
        }
        let Some(a) = self.active.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(c) = a.course.clone() else { return };
        let before = c.course.leaves();
        c.course.take_leaves(&Leaves::from_pairs(left));
        if c.course.leaves() != before
            && let Some(total) = a.course_duration()
        {
            a.duration = total;
        }
    }

    /// Where in its file the first instance of `id` playing is, seconds
    /// (the inspector's playhead on the waveform): along its course, or its
    /// in point and time at its speed; None when it isn't playing a file.
    pub fn file_place(&self, id: crate::show::CueId, m: &crate::show::MediaCue) -> Option<f64> {
        let a = self
            .active
            .iter()
            .find(|a| a.cue_id == id && !a.stopping && a.started)?;
        if !matches!(a.kind, ActiveKind::Audio(_) | ActiveKind::Video(_)) {
            return None;
        }
        if a.course.is_some() {
            return a.slice_place().map(|p| p.file);
        }
        let played = match &a.speed {
            Some(map) => map.media_at(a.elapsed) - map.media_at(a.lead),
            None => (a.elapsed - a.lead) * m.speed(),
        };
        let played = match a.pass_len {
            // A loop: its place in the pass, in the file's seconds.
            Some(len) if len > 0.0 => {
                let file_len = if a.speed.is_some() {
                    len
                } else {
                    len * m.speed()
                };
                played.rem_euclid(file_len.max(1e-6))
            }
            _ => played,
        };
        Some(m.start + played.max(0.0))
    }
}

#[cfg(test)]
#[path = "slices_tests.rs"]
mod tests;
