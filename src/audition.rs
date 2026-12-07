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

/// The copy of the show is made again at most this often while an audition
/// plays (a slider dragged doesn't clone the show every frame).
const RECOPY_MOST: f64 = 0.25;

/// A picture that holds until stopped stands, when the audition plays no
/// pictures, as a wait this long (seconds).
const HOLD_FOREVER: f64 = 1e9;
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
    /// What the copy was made from: the show's epoch and revision
    /// (`UiState::show_revision`) and whether it played pictures. It is made
    /// again only when one of them changed.
    copied: Option<(u64, u64, bool)>,
    /// Copies made (each a `Show::clone`).
    copies: u64,
    /// The show it was made from (`UiState::show_epoch`): another show
    /// opened stops it.
    epoch: Option<u64>,
    /// The show's revision at the last tick.
    revision: u64,
    /// No picture is wanted (the window closed, its picture off, the previews
    /// paused or off): its cues play their sound and time, decoding no picture.
    no_pictures: bool,
    /// Why nothing may be auditioned now, if so: the audition audio output
    /// is on channels the house plays on (`clash`).
    refused: Option<String>,
    /// What `refused` was worked out for (the show's revision, the output,
    /// the default device).
    clash_for: Option<(u64, Option<AuditionOutput>, Option<String>)>,
    /// The system's default audio output's name, as the app last found it.
    default_device: Option<String>,
    /// What stopped the audition, if a refusal did (said in the window until
    /// the next audition).
    stopped: Option<String>,
    /// An audition was asked for and refused (the status bar says so until
    /// the clash is put right).
    asked_refused: bool,
    /// Tests: the audio output an audition's engine is made with.
    #[cfg(test)]
    pub audio_for_test: Option<fn() -> AudioOut>,
    /// Seconds since the copy was last made (copies are made at most every
    /// `RECOPY_MOST`).
    since_copy: f64,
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
            // (Its silent mixer keeps the time; one that failed is said too:
            // the audition can't play until it is started again.)
            let failed = self
                .engine
                .as_ref()
                .and_then(|e| e.audio.device_status(None))
                .and_then(|s| s.error);
            return Some(match failed {
                Some(e) => format!(
                    "The sound is silent: no audition audio output is chosen ({choose_at}), \
                     and {e}."
                ),
                None => format!(
                    "The sound is silent: no audition audio output is chosen ({choose_at})."
                ),
            });
        };
        let e = self.engine.as_ref()?;
        let status = e.audio.device_status(None)?;
        if let Some(why) = status.error {
            return Some(format!(
                "The sound is silent: the audition audio output ({}) can't be opened: {why}",
                out.words()
            ));
        }
        let f = out.fold();
        (f.first + f.count > status.channels).then(|| {
            format!(
                "The sound is silent: {} has {} channels, and the audition is set to {} \
                 ({choose_at}).",
                status.name,
                status.channels,
                if f.count == 1 {
                    format!("channel {}", f.first + 1)
                } else {
                    format!("channels {}–{}", f.first + 1, f.first + 2)
                }
            )
        })
    }

    /// Why nothing may be auditioned now, in words, if so: the audition
    /// audio output is on channels the house plays on.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// What stopped the audition while it played, if a refusal did.
    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    /// What the status bar says of the audition, if anything: one stopped,
    /// or refused when it was asked for (not an output that merely overlaps
    /// the house while nothing is auditioned). Gone once the clash is.
    pub fn trouble(&self) -> Option<&str> {
        self.stopped
            .as_deref()
            .or(self.refused.as_deref().filter(|_| self.asked_refused))
    }

    /// The name the audition's device is known by, for telling it is the
    /// house's card: the one it opened calls itself, else the one chosen, else
    /// (the system's default) the default's as last found.
    fn audition_name(&self, out: &AuditionOutput) -> Option<String> {
        let open = self
            .engine
            .as_ref()
            .filter(|_| self.made_for.as_ref() == Some(&Some(out.clone())))
            .and_then(|e| opened_name(e.audio.device_status(None)));
        open.or_else(|| out.device.clone())
            .or_else(|| self.default_device.clone())
    }

    /// Whether `out` is on the house's channels (`clash`), worked out now.
    fn clash_now(&self, show: &Show, house: &Engine, out: &AuditionOutput) -> Option<String> {
        let mut cards = house_channels(show, house);
        // A house default with no device open yet: known by the default's
        // name as last found.
        for c in cards
            .iter_mut()
            .filter(|c| c.key.is_none() && c.name.is_none())
        {
            c.name = self.default_device.clone();
        }
        clash(&cards, out, self.audition_name(out).as_deref())
    }

    /// Each pass of the app: the chosen audition output opened ahead (so a
    /// device, which can take the system a moment to open, is never opened at
    /// an audition's GO; not while one plays), whether pictures are wanted,
    /// and whether the output is the house's (worked out again only when the
    /// show, the output or the default device changed).
    #[allow(clippy::too_many_arguments)]
    pub fn tend(
        &mut self,
        show: &Show,
        house: &Engine,
        revision: u64,
        output: Option<&AuditionOutput>,
        default_device: Option<&str>,
        pictures: bool,
    ) {
        self.revision = revision;
        self.default_device = default_device.map(str::to_string);
        self.no_pictures = !pictures;
        // Another audition output chosen while one plays: what plays stops
        // (it was the old output's, whose clash is no longer looked at).
        if self.is_active() && self.made_for.as_ref() != Some(&output.cloned()) {
            self.stop_all();
        }
        let key = (self.revision, output.cloned(), self.default_device.clone());
        if self.clash_for.as_ref() != Some(&key) {
            self.refused = output.and_then(|o| self.clash_now(show, house, o));
            self.clash_for = Some(key);
            // Refused while it plays (a house cue routed onto its channels):
            // it stops at once, and says why.
            if let Some(why) = self.refused.clone()
                && self.is_active()
            {
                self.stop_all();
                self.stopped = Some(format!("The audition was stopped. {why}"));
            }
            // The clash put right: nothing more to say of it.
            if self.refused.is_none() {
                self.stopped = None;
                self.asked_refused = false;
            }
        }
        let wanted = output.cloned();
        if wanted.is_none()
            || self.refused.is_some()
            || self.is_active()
            || self.made_for.as_ref() == Some(&wanted)
        {
            return;
        }
        self.ready(show, house, output);
    }

    /// Whether a picture is wanted (the app says each pass, `tend`; an
    /// audition that opens the window says so at once).
    pub fn set_pictures(&mut self, on: bool) {
        self.no_pictures = !on;
    }

    /// Try again to open its audio output if it failed or was unplugged
    /// (`present`: the devices connected now), as the house's are.
    pub fn retry_failed(&mut self, present: &[String]) {
        if let Some(e) = self.engine.as_mut() {
            e.audio.retry_failed(present);
        }
    }

    /// Copies of the show made so far (tests).
    #[cfg(test)]
    pub fn copies(&self) -> u64 {
        self.copies
    }

    /// Audition cue `id` by itself, now (its pre-wait not waited), armed or not.
    pub fn cue(&mut self, show: &Show, house: &Engine, output: Option<&AuditionOutput>, id: CueId) {
        if show.cue(id).is_none() {
            return;
        }
        self.forget_by_hand_if_idle();
        self.by_hand.insert(id);
        self.ready(show, house, output);
        if self.refused.is_none() {
            self.fire(id);
        } else {
            self.asked_refused = true;
        }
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
        if self.refused.is_none() {
            self.fire(id);
        } else {
            self.asked_refused = true;
        }
        true
    }

    /// Nothing auditioning: what was auditioned by hand is over (a send cue
    /// takes no time, so no tick of an active engine ever cleared it).
    fn forget_by_hand_if_idle(&mut self) {
        if !self.is_active() {
            self.by_hand.clear();
        }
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
        self.stopped = None;
        self.refused = wanted.as_ref().and_then(|o| self.clash_now(show, house, o));
        #[cfg(test)]
        let made = self.audio_for_test;
        #[cfg(not(test))]
        let made: Option<fn() -> AudioOut> = None;
        self.engine.get_or_insert_with(|| {
            let audio = match (&wanted, made) {
                (_, Some(make)) => make(),
                (Some(o), None) => AudioOut::folded(o.fold()),
                (None, None) => AudioOut::silent(),
            };
            Engine::for_audition(house.ff.clone(), audio)
        });
        // An audition by hand changes what is armed: a copy of its own.
        self.make_copy(show, Some(house));
        let copy = self.copy.as_ref().expect("just made");
        let e = self.engine.as_mut().expect("just made");
        // (Refused: its device isn't opened.)
        if let Some(o) = wanted.as_ref().filter(|_| self.refused.is_none()) {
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
        // Opened now: by the name its device calls itself, it may be the
        // house's card after all.
        if self.refused.is_none() {
            self.refused = wanted.as_ref().and_then(|o| self.clash_now(show, house, o));
        }
    }

    /// Run it on by `dt` seconds (each pass of the app, beside the show's
    /// engine). `epoch`: the show's (`UiState::show_epoch`); another show
    /// stops it.
    pub fn tick(&mut self, show: &Show, house: &Engine, epoch: u64, revision: u64, dt: f64) {
        if self.epoch != Some(epoch) {
            if self.epoch.is_some() {
                self.stop_all();
                self.by_hand.clear();
            }
            self.epoch = Some(epoch);
        }
        self.revision = revision;
        let Some(e) = self.engine.as_mut() else {
            return;
        };
        if !e.is_active() {
            // Idle: nothing kept ready (no FFmpeg left running for a cue
            // that would have followed).
            e.let_go_of_ready();
            return;
        }
        self.since_copy += dt.max(0.0);
        let key = (epoch, revision, !self.no_pictures);
        if self.copy.is_none() || (self.copied != Some(key) && self.since_copy >= RECOPY_MOST) {
            self.make_copy(show, Some(house));
        }
        let (Some(e), Some(copy)) = (self.engine.as_mut(), self.copy.as_ref()) else {
            return;
        };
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
                    // (A still stood in for by a wait holds: no length.)
                    duration: a.duration.filter(|d| *d < HOLD_FOREVER),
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

    /// The copy made again from `show` (a `Show::clone`), its pictures
    /// taken out when none is wanted (`strip_pictures`).
    fn make_copy(&mut self, show: &Show, house: Option<&Engine>) {
        let mut copy = audition_copy(show, &self.by_hand);
        if self.no_pictures
            && let Some(e) = self.engine.as_mut()
        {
            strip_pictures(&mut copy, show, house, e);
        }
        self.copy = Some(copy);
        self.copies += 1;
        self.since_copy = 0.0;
        self.copied = Some((self.epoch.unwrap_or(0), self.revision, !self.no_pictures));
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

/// No picture is decoded for the audition (its window closed, its picture
/// off, the previews paused): a film plays its sound alone (or, with none,
/// stands as a wait of its length), and a still, title, shape or shader as a
/// wait of its time. A cue whose file isn't read yet is left as it is.
fn strip_pictures(copy: &mut Show, show: &Show, house: Option<&Engine>, e: &mut Engine) {
    use crate::show::{CueKind, WaitCue};
    for c in &mut copy.cues {
        let Some(original) = show.cue(c.id) else {
            continue;
        };
        let wait = |e: &mut Engine| match e.cue_duration(show, original) {
            Some(Some(d)) => Some(CueKind::Wait(WaitCue { duration: d })),
            Some(None) => Some(CueKind::Wait(WaitCue {
                duration: HOLD_FOREVER,
            })),
            None => None,
        };
        let kind = match &c.kind {
            CueKind::Video(m) => {
                let info = house
                    .and_then(|h| h.probe_info(m))
                    .or_else(|| match e.media_probe(m) {
                        crate::media::ProbeState::Ready(i) => Some(i),
                        _ => None,
                    });
                match info {
                    Some(i) if i.has_audio => Some(CueKind::Audio(m.clone())),
                    Some(_) => wait(e),
                    None => None,
                }
            }
            CueKind::Image(_) | CueKind::Text(_) | CueKind::Shape(_) | CueKind::Shader(_) => {
                wait(e)
            }
            _ => None,
        };
        if let Some(k) = kind {
            c.kind = k;
        }
    }
}

/// A card the house plays on here: the key its `AudioOut` opens it by
/// (None: the system's default), the name the device it opened calls itself
/// (None if it has none open), and the channels the show plays on there.
#[derive(Clone, Debug, PartialEq)]
pub struct HouseCard {
    pub key: Option<String>,
    pub name: Option<String>,
    pub channels: Vec<u16>,
}

/// The name an open device calls itself, without the " (muted)" NewQ adds
/// under `NEWQ_MUTE` (None when it couldn't be opened).
fn opened_name(status: Option<crate::media::audio::DeviceStatus>) -> Option<String> {
    let s = status.filter(|s| s.error.is_none())?;
    Some(s.name.trim_end_matches(" (muted)").to_string())
}

/// The device channels the house plays on here, by card: what armed cues
/// actually route (a cue's pair or matrix; a bus's points or speakers when
/// an armed cue plays on it; LTC).
pub fn house_channels(show: &Show, house: &Engine) -> Vec<HouseCard> {
    use crate::show::CueKind;
    let first = show.audio_outputs.first().map(|o| o.id);
    let mut used: Vec<(Option<crate::show::AudioOutputId>, u16)> = Vec::new();
    let mut buses: Vec<crate::show::BusId> = Vec::new();
    for (i, c) in show.cues.iter().enumerate() {
        // Armed, or sounding now (disarmed while it plays, by hand or by a
        // control cue: it is still heard in the house).
        if !show.is_armed(i) && !house.active.iter().any(|a| a.cue_id == c.id) {
            continue;
        }
        if let CueKind::Timecode(t) = &c.kind {
            if t.sends.ltc() {
                used.push((t.ltc_output.or(first), t.ltc_channel));
            }
            continue;
        }
        let Some(m) = c.kind.media() else { continue };
        if !matches!(
            c.kind,
            CueKind::Audio(_) | CueKind::Video(_) | CueKind::LiveAudio(_) | CueKind::Camera(_)
        ) {
            continue;
        }
        // On a bus: the bus's channels (below).
        if let Some(b) = m.audio_bus {
            if !buses.contains(&b) {
                buses.push(b);
            }
            continue;
        }
        let out = m.audio_output.or(first);
        if m.matrix.is_empty() {
            used.push((out, m.audio_channel));
            used.push((out, m.audio_channel.saturating_add(1)));
        } else {
            used.extend(m.matrix.iter().map(|p| (out, p.to)));
        }
    }
    for b in show.audio_buses.iter().filter(|b| buses.contains(&b.id)) {
        let out = b
            .output
            .filter(|o| show.audio_outputs.iter().any(|x| x.id == *o))
            .or(first);
        match show.room_of(b.id) {
            Some((_, speakers)) => used.extend(speakers.iter().map(|s| (out, s.channel))),
            None => used.extend(b.points().iter().map(|(_, to, _)| (out, *to as u16))),
        }
    }
    let mut cards: Vec<HouseCard> = Vec::new();
    for (out, ch) in used {
        let Some(key) = house.audio.device_key(out) else {
            continue; // played on other computers only
        };
        let name = opened_name(house.audio.device_status(out));
        match cards.iter_mut().find(|c| c.key == key) {
            Some(c) => {
                if !c.channels.contains(&ch) {
                    c.channels.push(ch);
                }
            }
            None => cards.push(HouseCard {
                key,
                name,
                channels: vec![ch],
            }),
        }
    }
    cards
}

/// Why `out` may not be auditioned on, in words, if it may not: it is the
/// same card as one the house plays on here and its channels are among those
/// the house plays on there (`house_channels`). The same card: the same key,
/// or the same name as the devices opened call themselves (`name`: the
/// audition's own device's, once open; else the one chosen, or for the
/// system's default the default's name as last found). Other channels of the
/// same card are the common case (headphones on 3-4 of a 4-out interface).
/// Aliases of one card (ALSA's default, pipewire and sysdefault, a Mac's
/// aggregate device) can't be told apart by name.
pub fn clash(house: &[HouseCard], out: &AuditionOutput, name: Option<&str>) -> Option<String> {
    let same = |c: &HouseCard| c.key == out.device || (name.is_some() && c.name.as_deref() == name);
    let f = out.fold();
    let ours: Vec<u16> = (f.first..f.first + f.count).collect();
    let card = house
        .iter()
        .find(|c| same(c) && c.channels.iter().any(|ch| ours.contains(ch)))?;
    let mut hit: Vec<u16> = card
        .channels
        .iter()
        .copied()
        .filter(|c| ours.contains(c))
        .collect();
    hit.sort_unstable();
    let list = hit
        .iter()
        .map(|c| (c + 1).to_string())
        .collect::<Vec<_>>()
        .join(" and ");
    Some(format!(
        "Not auditioned: the audition audio output ({}) is where the house plays: the show's \
         cues play on channel {list} of that device. Choose other channels or another device.",
        out.words()
    ))
}

#[cfg(test)]
#[path = "audition_tests.rs"]
mod tests;
