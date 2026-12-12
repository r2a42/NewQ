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

/// How long (the cue's age, seconds) an owed restart that failed waits
/// before it is tried again (as a card looks again at its file,
/// `cards::CARD_EVERY`).
pub(super) const RESTART_EVERY: f64 = 1.0;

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
///
/// `rate`: the cue's steady speed. A Hap film's frames are the file's, so
/// at a slow speed each is longer in the cue's time (at a fast one, no
/// shorter than at its own speed); a decoded film's come at
/// its rate in the cue's time whatever the speed. (A film of 1 frame a second
/// or fewer is read by the probe as 30 a second: its margin is then a
/// second, short of its picture reader's 8 frames.)
pub fn devamp_margin(info: &crate::media::ffmpeg::MediaInfo, rate: f64) -> f64 {
    match &info.video {
        // (Hap by the file's codec, not by whether this computer's card
        // takes Hap: the same margin on every computer.)
        Some(v) => margin_for(v.fps, v.codec == "hap", rate),
        None => DEVAMP_MARGIN,
    }
}

/// `devamp_margin` for a film of `fps` frames a second, played as Hap or not.
pub fn margin_for(fps: f64, hap: bool, rate: f64) -> f64 {
    if !(fps.is_finite() && fps > 0.0) {
        return DEVAMP_MARGIN;
    }
    let rate = if rate.is_finite() {
        rate.clamp(crate::show::MIN_RATE, crate::show::MAX_RATE)
    } else {
        1.0
    };
    // (Faster than its own speed, a Hap film keeps the margin it has at
    // its own speed: never less room than that for its reader.)
    let per_cue_sec = if hap { fps * rate.min(1.0) } else { fps };
    DEVAMP_MARGIN.max(8.0 / per_cue_sec)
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
    ///
    /// `due`: the shared time the devamp was due, when ticking by a shared
    /// clock (a command's, or a control cue's after its pre-wait or an
    /// auto-follow): the cue's time then is worked out from its anchor, the
    /// same on every computer whatever frame each did it in.
    pub(super) fn devamp_course(a: &mut ActiveCue, late: f64, due: Option<f64>) -> Option<bool> {
        let c = a.course.clone()?;
        let at = match (due, a.anchor) {
            (Some(due), Some(anchor)) => due - anchor,
            _ => a.elapsed - late,
        }
        .max(a.lead);
        let now = a.course_time_at(at)?;
        let ahead = a.course_time_at(at + c.margin)? - now;
        let Some(d) = c.course.devamp(now, ahead) else {
            return Some(false);
        };
        if let Some(total) = a.course_duration() {
            a.duration = total;
        }
        // Decoders started for a jump that hasn't come in yet follow it too.
        if let Some(sc) = a.seeking.as_ref().and_then(|s| s.course.as_ref()) {
            sc.course.take_leaves(&c.course.leaves());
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
    ///
    /// Returns the cue when its record was changed.
    pub(super) fn take_slices_left(
        &mut self,
        show: &Show,
        instance: u64,
        left: &[[u32; 2]],
    ) -> Option<crate::show::CueId> {
        let a = self.active.iter_mut().find(|a| a.instance == instance)?;
        let c = a.course.clone()?;
        let before = c.course.leaves();
        let theirs = Leaves::from_pairs(left);
        if !c.course.take_leaves(&theirs) {
            return None;
        }
        let cue = a.cue_id;
        if let Some(total) = a.course_duration() {
            a.duration = total;
        }
        // Decoders started for a jump that hasn't come in yet follow it too.
        if let Some(sc) = a.seeking.as_ref().and_then(|s| s.course.as_ref()) {
            sc.course.take_leaves(&theirs);
        }
        // Where the readers may be by now, on either record.
        let (Some(now), Some(ahead)) = (
            a.course_time_at(a.elapsed),
            a.course_time_at(a.elapsed + c.margin),
        ) else {
            return Some(cue);
        };
        let differs = [now, ahead].iter().any(|t| {
            let (x, y) = (c.course.at_with(*t, &before), c.course.at_with(*t, &theirs));
            x.map(|p| (p.slice, p.pass)) != y.map(|p| (p.slice, p.pass))
        });
        // (Also when a jump under way was got ready on the old record.)
        if differs || a.seeking.is_some() {
            a.restart_owed = true;
            self.owed_restarts(show);
        }
        Some(cue)
    }

    /// Start again the decoders of the cues whose slices were put right as
    /// the primary's (`restart_owed`), once each can: started, not stopping
    /// and no jump under way. Its time goes on as it is: the decoders are
    /// started a little ahead of it and come in in step (`cards::TAKE_UP_LEAD`,
    /// as a file taken up from its card), never behind and running to catch
    /// up (R21).
    pub(super) fn owed_restarts(&mut self, show: &Show) {
        let paused = self.paused;
        let mut due: Vec<(u64, f64, crate::show::CueId)> = Vec::new();
        let mut dropped: Vec<u64> = Vec::new();
        for a in self
            .active
            .iter()
            .filter(|a| a.restart_owed && a.started && !a.stopping && a.seeking.is_none())
        {
            // One that failed is tried again only a while later.
            if a.restart_tried.is_some_and(|t| a.age - t < RESTART_EVERY) {
                continue;
            }
            // (Its time stands while paused or held: no lead it won't reach.)
            let lead = if paused || a.hold {
                0.0
            } else {
                super::cards::TAKE_UP_LEAD
            };
            let to = a.elapsed + lead;
            // Nearly over: it plays out as it is (as `cards::take_up`'s card).
            let nearly_over = a.duration.is_some_and(|d| to >= d - 0.05);
            // Its file gone from here meanwhile: it plays on as it is (its
            // decoders have it open), nothing to start again from.
            let here = show.cue(a.cue_id).is_none_or(|c| {
                c.played(a.choice)
                    .kind
                    .file_media()
                    .is_none_or(|m| self.local_media(m).is_here())
            });
            if nearly_over || !here {
                dropped.push(a.instance);
                if !here {
                    log::info!(
                        "show network: cue {}'s slices were put right as the primary's, but its file isn't here now: it plays on as it is",
                        a.cue_id.0
                    );
                }
                continue;
            }
            due.push((a.instance, to, a.cue_id));
        }
        for a in self
            .active
            .iter_mut()
            .filter(|a| dropped.contains(&a.instance))
        {
            a.restart_owed = false;
            a.restart_failed = false;
            a.restart_tried = None;
        }
        for (instance, to, cue) in due {
            match self.seek_at(show, instance, to, true) {
                Ok(()) => {
                    if let Some(a) = self.active.iter_mut().find(|a| a.instance == instance) {
                        a.restart_owed = false;
                        a.restart_failed = false;
                        a.restart_tried = None;
                    }
                    log::info!(
                        "show network: cue {}'s slices put right as the primary's: its sound and picture start again where it is",
                        cue.0
                    );
                }
                // Still owed: tried again `RESTART_EVERY` later (said once).
                Err(e) => {
                    if let Some(a) = self.active.iter_mut().find(|a| a.instance == instance) {
                        a.restart_tried = Some(a.age);
                        if !a.restart_failed {
                            a.restart_failed = true;
                            log::info!(
                                "show network: cue {}'s slices couldn't be put right here yet ({e}); tried again",
                                cue.0
                            );
                        }
                    }
                }
            }
        }
        // A cue that has stopped owes nothing.
        for a in self.active.iter_mut().filter(|a| a.stopping) {
            a.restart_owed = false;
        }
    }

    /// Whether instance `instance`'s record of the slices it has left
    /// differs from `left` (the primary's).
    pub(super) fn slices_differ(&self, instance: u64, left: &[[u32; 2]]) -> bool {
        self.active
            .iter()
            .find(|a| a.instance == instance)
            .and_then(|a| a.course.as_ref())
            .is_some_and(|c| {
                let (ours, theirs) = (c.course.leaves(), Leaves::from_pairs(left));
                let n = ours.0.len().max(theirs.0.len());
                (0..n).any(|i| ours.of(i) != theirs.of(i))
            })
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
