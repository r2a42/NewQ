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
use crate::show::{MediaCue, Show};
use std::sync::Arc;

/// A cue playing along a course of slices: the course its readers share,
/// its steady speed (a keyframed one is `ActiveCue::speed`, and this is 1)
/// and how far ahead of the cue's time its readers may be (`devamp_margin`).
#[derive(Clone, Debug)]
pub struct CourseNow {
    pub course: Arc<Course>,
    pub rate: f64,
    pub margin: f64,
}

/// How far ahead (cue seconds) a cue's readers may be, from its file, so
/// every computer works out the same: a second, or a film's picture reader's
/// frames (its queue, the frame waiting and the one shown, about eight) when
/// its frames are slower than that (under about 8 a second).
pub fn devamp_margin(info: &crate::media::ffmpeg::MediaInfo) -> f64 {
    let frames = info
        .video
        .as_ref()
        .map(|v| v.fps)
        .filter(|f| f.is_finite() && *f > 0.0)
        .map_or(0.0, |fps| 8.0 / fps);
    DEVAMP_MARGIN.max(frames)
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
    ///
    /// `late`: how late the command doing it is here (a network command):
    /// worked out at the cue's time when it was due, as on the primary.
    pub(super) fn devamp_course(a: &mut ActiveCue, late: f64) -> Option<bool> {
        let c = a.course.clone()?;
        let at = (a.elapsed - late).max(a.lead);
        let now = a.course_time_at(at)?;
        let ahead = a.course_time_at(at + c.margin)? - now;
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

    /// Take the primary's record of the slices a cue has left
    /// (`net::play::CueNow`) in place of this one's: a devamp missed, or done
    /// at another pass here. When its readers may already be on a pass the
    /// primary's record doesn't have (the places differ within the margin),
    /// they are started again where the cue is, on the primary's course.
    pub(super) fn take_slices_left(&mut self, show: &Show, instance: u64, left: &[[u32; 2]]) {
        let Some(a) = self.active.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(c) = a.course.clone() else { return };
        let before = c.course.leaves();
        let theirs = Leaves::from_pairs(left);
        if !c.course.take_leaves(&theirs) {
            return;
        }
        if let Some(total) = a.course_duration() {
            a.duration = total;
        }
        // Where the readers may be by now, on either record.
        let (Some(now), Some(ahead)) = (
            a.course_time_at(a.elapsed),
            a.course_time_at(a.elapsed + c.margin),
        ) else {
            return;
        };
        let differs = [now, ahead].iter().any(|t| {
            let (x, y) = (c.course.at_with(*t, &before), c.course.at_with(*t, &theirs));
            x.map(|p| (p.slice, p.pass)) != y.map(|p| (p.slice, p.pass))
        });
        if differs && a.started && !a.stopping && a.seeking.is_none() {
            let to = a.elapsed;
            log::info!(
                "show network: cue {}'s slices put right as the primary's: its sound and picture start again where it is",
                a.cue_id.0
            );
            if let Err(e) = self.seek_at(show, instance, to) {
                log::debug!("show network: slices couldn't be put right here: {e}");
            }
        }
    }

    /// Why a cue's level envelope isn't played (`Prepared::warning`).
    pub(super) fn envelope_unplayable(m: &MediaCue) -> &'static str {
        if m.sequence.is_some() {
            "its level envelope isn't played: an image sequence has no sound"
        } else {
            "its level envelope isn't played: it loops a file whose length isn't known \
             (set an out point)"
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
