//! Audition (QLab's Audition window and its "audition" GO): a cue heard and
//! seen by the operator alone, while the show plays or the house is in.
//!
//! **The seam: an engine of its own.** An audition is played by a second
//! `Engine` (`Engine::for_audition`) on a copy of the show (`audition_copy`),
//! never by the show's. Everything the house hears and sees is read from the
//! show's engine alone (its `active` cues, its layers, its buses, its net gate,
//! its playhead), so an audition can't reach the house by a reader that forgot
//! a filter: it has its own `active`, playhead, buses, screens and timelines,
//! a show-network gate that is off (it is never sent, R21), an outbox that
//! sends nothing (`Outbox::dry`; send and timecode cues say in words what they
//! would have sent, `Engine::take_would_send`), no LTC voice, no camera or
//! live input, and its arm/disarm edits are dropped. Fades, levels and a cue's
//! own effects apply, as they would in the show, to the audition's own cues.
//!
//! Its sound goes to the audition audio output chosen on this computer
//! (`AuditionOutput`, in `Prefs`): every audio output of the copy plays on that
//! one device, whose mixer folds the show's channels onto the audition's
//! (`media::audio::Fold`), so a cue routed to channels 7 and 8 of the house
//! interface is still heard in the headphones. With none chosen, its sound is
//! mixed and thrown away (`AudioOut::silent`): the picture and the timing play,
//! and the panel says the sound is silent and why. Its pictures are drawn by
//! the app (`App::audition_picture`) into the Audition window
//! (`ui/audition.rs`), as a preview is, through the one preview governor.

use crate::engine::Engine;
use crate::media::audio::{AudioOut, Fold};
use crate::show::{CueId, OutputId, Show};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

/// The audio output auditions are heard on, on this computer (`Prefs`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditionOutput {
    /// The device's name; None: the system's default device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The first of its channels it plays on, from 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub first: u16,
    /// How many: 2 (a pair, headphones) or 1.
    #[serde(default = "two", skip_serializing_if = "is_two")]
    pub channels: u16,
}

fn is_zero(v: &u16) -> bool {
    *v == 0
}
fn two() -> u16 {
    2
}
fn is_two(v: &u16) -> bool {
    *v == 2
}

impl Default for AuditionOutput {
    fn default() -> AuditionOutput {
        AuditionOutput {
            device: None,
            first: 0,
            channels: 2,
        }
    }
}

impl AuditionOutput {
    /// Where its sound goes on the device. (A count from a hand-edited file
    /// may be anything: 1 or 2.)
    pub fn fold(&self) -> Fold {
        Fold {
            first: self.first.min(63),
            count: if self.channels == 1 { 1 } else { 2 },
        }
    }

    /// "Headphones, channels 3–4", for the panel.
    pub fn words(&self) -> String {
        let device = self
            .device
            .as_deref()
            .unwrap_or("the system's default device");
        let f = self.fold();
        if f.count == 1 {
            format!("{device}, channel {}", f.first + 1)
        } else {
            format!("{device}, channels {}–{}", f.first + 1, f.first + 2)
        }
    }
}

/// How often the copy of the show is made again while an audition plays, in
/// seconds of its ticks: an edit (a level, a fade) is heard this soon.
const RECOPY_EVERY: f64 = 0.25;
/// Lines of what the audition would have sent, kept for the panel.
const SAID_KEPT: usize = 20;
/// The audition decodes pictures no larger than this: it is a preview, and
/// must not take decoding from the displays.
const PICTURE_MOST: (u32, u32) = (960, 540);

/// Something the audition said: what a cue would have sent, or why it wasn't
/// played. By cue number and name, as they were then.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub cue: CueId,
    pub number: String,
    pub name: String,
    pub words: String,
}

/// A cue auditioning now, for the panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub instance: Option<u64>,
    pub cue: CueId,
    pub number: String,
    pub name: String,
    /// Seconds in, and its length if it has one; for a pre-wait, how long
    /// is left of it (`waiting`).
    pub elapsed: f64,
    pub duration: Option<f64>,
    pub waiting: bool,
}

/// The audition: its engine (made at the first audition) and its copy of the show.
#[derive(Default)]
pub struct Audition {
    engine: Option<Engine>,
    /// The audio output the engine was made for (None: silent).
    made_for: Option<Option<AuditionOutput>>,
    copy: Option<Show>,
    since_copy: f64,
    /// The show it was made from (`UiState::show_epoch`): another show
    /// opened stops it.
    epoch: Option<u64>,
    /// Cues auditioned by hand: armed in the copy, their pre-wait not waited.
    by_hand: HashSet<CueId>,
    said: VecDeque<Said>,
    /// The display whose picture the window shows: the last visual cue's.
    pub display: Option<OutputId>,
}

impl Audition {
    /// Whether anything is auditioning (the app keeps ticking it meanwhile).
    pub fn is_active(&self) -> bool {
        self.engine.as_ref().is_some_and(Engine::is_active)
    }

    /// The audition's engine, once made (tests, the app's pictures).
    pub fn engine(&self) -> Option<&Engine> {
        self.engine.as_ref()
    }

    #[cfg(test)]
    pub fn engine_mut(&mut self) -> Option<&mut Engine> {
        self.engine.as_mut()
    }

    /// The copy of the show the audition plays.
    #[cfg(test)]
    pub fn show(&self) -> Option<&Show> {
        self.copy.as_ref()
    }

    /// For tests: the audition made with `engine` (its sound on a test card).
    #[cfg(test)]
    pub fn with_engine(engine: Engine, output: Option<AuditionOutput>) -> Audition {
        assert!(engine.is_audition());
        Audition {
            engine: Some(engine),
            made_for: Some(output),
            ..Audition::default()
        }
    }

    /// Why its sound isn't heard, if it isn't, in words for the panel;
    /// `choose_at`: where the audition audio output is chosen.
    pub fn silent_because(
        &self,
        output: Option<&AuditionOutput>,
        choose_at: &str,
    ) -> Option<String> {
        let Some(out) = output else {
            return Some(format!(
                "The sound is silent: no audition audio output is chosen ({choose_at})."
            ));
        };
        let e = self.engine.as_ref()?;
        let status = e.audio.device_status(None)?;
        status.error.map(|why| {
            format!(
                "The sound is silent: the audition audio output ({}) can't be opened: {why}",
                out.words()
            )
        })
    }

    /// Audition cue `id` by itself, now (its pre-wait not waited), armed or not.
    pub fn cue(&mut self, show: &Show, house: &Engine, output: Option<&AuditionOutput>, id: CueId) {
        if show.cue(id).is_none() {
            return;
        }
        self.forget_by_hand_if_idle();
        self.by_hand.insert(id);
        self.ready(show, house, output);
        self.fire(id);
    }

    /// Audition from the cue standing by in the show (what GO would fire
    /// next), with what it continues into. The show's playhead is only read.
    /// False if nothing stands by.
    pub fn play_from_here(
        &mut self,
        show: &Show,
        house: &Engine,
        output: Option<&AuditionOutput>,
    ) -> bool {
        let Some(id) = standing_by(show, house) else {
            return false;
        };
        self.forget_by_hand_if_idle();
        self.ready(show, house, output);
        self.fire(id);
        true
    }

    /// Nothing auditioning: what was auditioned by hand is over (a send cue
    /// takes no time, so no tick of an active engine ever cleared it).
    fn forget_by_hand_if_idle(&mut self) {
        if !self.is_active() {
            self.by_hand.clear();
        }
    }

    /// Open the audition audio output ahead of the first audition (each pass:
    /// cheap unless the setting changed), so that opening a device, which
    /// can take the system a moment, is never at an audition's GO. Not while
    /// one plays (that output is changed at the next audition).
    pub fn keep_open(&mut self, show: &Show, house: &Engine, output: Option<&AuditionOutput>) {
        let wanted = output.cloned();
        if wanted.is_none() || self.is_active() || self.made_for.as_ref() == Some(&wanted) {
            return;
        }
        self.ready(show, house, output);
    }

    fn fire(&mut self, id: CueId) {
        let (Some(e), Some(copy)) = (self.engine.as_mut(), self.copy.as_ref()) else {
            return;
        };
        e.fire(copy, id);
        if let Some(d) = copy
            .cue(id)
            .and_then(|c| c.kind.media())
            .and_then(|m| m.output)
        {
            self.display = Some(d);
        }
        self.take_said();
    }

    /// The engine made (for `output`, again if that changed) and the copy fresh.
    fn ready(&mut self, show: &Show, house: &Engine, output: Option<&AuditionOutput>) {
        let wanted = output.cloned();
        if self.made_for.as_ref() != Some(&wanted) {
            // Another audio output: what plays stops, and it starts afresh there.
            self.engine = None;
            self.made_for = Some(wanted.clone());
        }
        self.copy = Some(audition_copy(show, &self.by_hand));
        self.since_copy = 0.0;
        let copy = self.copy.as_ref().expect("just made");
        let e = self.engine.get_or_insert_with(|| {
            let audio = match &wanted {
                Some(o) => AudioOut::folded(o.fold()),
                None => AudioOut::silent(),
            };
            Engine::for_audition(house.ff.clone(), audio)
        });
        if let Some(o) = &wanted {
            let here: Vec<_> = copy
                .audio_outputs
                .iter()
                .map(|a| (a.id, Some(o.device.clone())))
                .collect();
            e.audio.sync_placed(&here);
        }
        e.output_sizes = house
            .output_sizes
            .iter()
            .map(|(id, size)| (*id, preview_size(*size)))
            .collect();
    }

    /// Run it on by `dt` seconds (each pass of the app, beside the show's
    /// engine). `epoch`: the show's (`UiState::show_epoch`); another show
    /// stops it.
    pub fn tick(&mut self, show: &Show, epoch: u64, dt: f64) {
        if self.epoch != Some(epoch) {
            if self.epoch.is_some() {
                self.stop_all();
                self.by_hand.clear();
            }
            self.epoch = Some(epoch);
        }
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        if !e.is_active() {
            return;
        }
        self.since_copy += dt.max(0.0);
        if self.since_copy >= RECOPY_EVERY || self.copy.is_none() {
            self.copy = Some(audition_copy(show, &self.by_hand));
            self.since_copy = 0.0;
        }
        let copy = self.copy.as_ref().expect("made above");
        e.tick(copy, dt);
        // A control cue's arm or disarm is the show's to make: never from here.
        let _ = e.take_show_edits();
        if !e.is_active() {
            self.by_hand.clear();
        }
        self.take_said();
    }

    /// Stop one cue auditioning (by its instance).
    pub fn stop(&mut self, instance: u64) {
        if let Some(e) = self.engine.as_mut() {
            e.stop_instance(instance, 0.0);
        }
    }

    /// Stop a cue waiting out its pre-wait in the audition.
    pub fn stop_waiting(&mut self, cue: CueId) {
        if let Some(e) = self.engine.as_mut() {
            e.pending.retain(|p| p.cue_id != cue);
        }
    }

    /// Stop everything auditioning, and forget what it said.
    pub fn stop_all(&mut self) {
        if let Some(e) = self.engine.as_mut() {
            e.stop_all(0.0);
        }
        self.said.clear();
    }

    /// What is auditioning now, for the panel: the cues playing, then those
    /// waiting out a pre-wait.
    pub fn rows(&self) -> Vec<Row> {
        let (Some(e), Some(copy)) = (self.engine.as_ref(), self.copy.as_ref()) else {
            return Vec::new();
        };
        let named = |id: CueId| {
            copy.cue(id)
                .map_or_else(Default::default, |c| (c.number.clone(), c.name.clone()))
        };
        let mut rows: Vec<Row> = e
            .active
            .iter()
            .filter(|a| !a.stopping)
            .map(|a| {
                let (number, name) = named(a.cue_id);
                Row {
                    instance: Some(a.instance),
                    cue: a.cue_id,
                    number,
                    name,
                    elapsed: a.elapsed.max(0.0),
                    duration: a.duration,
                    waiting: false,
                }
            })
            .collect();
        rows.extend(e.pending.iter().map(|p| {
            let (number, name) = named(p.cue_id);
            Row {
                instance: None,
                cue: p.cue_id,
                number,
                name,
                elapsed: p.remaining.max(0.0),
                duration: None,
                waiting: true,
            }
        }));
        rows
    }

    /// What the audition would have sent, or didn't play, newest last.
    pub fn said(&self) -> impl Iterator<Item = &Said> {
        self.said.iter()
    }

    /// What its engine said went wrong lately (a file missing), newest last.
    pub fn messages(&self) -> Vec<String> {
        self.engine
            .as_ref()
            .map(|e| e.messages.iter().map(|(_, m)| m.clone()).collect())
            .unwrap_or_default()
    }

    fn take_said(&mut self) {
        let (Some(e), Some(copy)) = (self.engine.as_mut(), self.copy.as_ref()) else {
            return;
        };
        for (cue, words) in e.take_would_send() {
            let (number, name) = copy
                .cue(cue)
                .map_or_else(Default::default, |c| (c.number.clone(), c.name.clone()));
            self.said.push_back(Said {
                cue,
                number,
                name,
                words,
            });
            while self.said.len() > SAID_KEPT {
                self.said.pop_front();
            }
        }
    }
}

/// What GO would fire next in the show: the cue standing by (a slide show's
/// next slide, a timeline's next clip). The show's engine is only read.
pub fn standing_by(show: &Show, house: &Engine) -> Option<CueId> {
    match house.go_plan(show) {
        crate::engine::GoPlan::Cue(c) => c,
        crate::engine::GoPlan::Slide { slide, .. } => Some(slide),
        crate::engine::GoPlan::Timeline { then, .. } => then,
    }
}

/// A display's size as the audition decodes for it: no larger than a preview.
fn preview_size((w, h): (u32, u32)) -> (u32, u32) {
    let (mw, mh) = PICTURE_MOST;
    if w <= mw && h <= mh {
        return (w, h);
    }
    let k = (f64::from(mw) / f64::from(w.max(1))).min(f64::from(mh) / f64::from(h.max(1)));
    (
        ((f64::from(w) * k).round() as u32).max(2),
        ((f64::from(h) * k).round() as u32).max(2),
    )
}

/// The show as the audition plays it: each audio output plain (no EQ, delay,
/// limiter or speakers of the room: they are the house's) and played on this
/// computer alone, at least one there (so a cue that chooses none still plays
/// on the audition's); the cues auditioned by hand armed, their pre-wait not
/// waited. Nothing else changes: displays, layers, buses, fades and effects
/// are the show's.
pub fn audition_copy(show: &Show, by_hand: &HashSet<CueId>) -> Show {
    let mut copy = show.clone();
    for o in &mut copy.audio_outputs {
        o.processing = Default::default();
        o.speakers.clear();
        o.delay_ms = 0;
        o.computers.clear();
        o.devices_on.clear();
    }
    if copy.audio_outputs.is_empty() {
        copy.add_audio_output();
    }
    for c in &mut copy.cues {
        if by_hand.contains(&c.id) {
            c.armed = true;
            c.pre_wait = 0.0;
        }
    }
    copy
}

#[cfg(test)]
#[path = "audition_tests.rs"]
mod tests;
