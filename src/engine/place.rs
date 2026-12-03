//! Sound placed in the room as the show plays (`show::room`): each tick,
//! every playing cue on a bus placed in the room is panned over its
//! output's speakers by where it is (`media::audio::pan`, worked out here,
//! off the audio thread, only when its place or the speakers change; the
//! mixer glides to the new gains over a buffer).
//!
//! A cue is at its own place (`MediaCue::place`, followed as it is edited)
//! until a fade cue moves it; then it keeps where it was moved to for as
//! long as it plays. The move keeps to its fade cue's own time, as a bus's
//! fade does (`engine/buses.rs`): it stands while the show is paused,
//! follows a timeline's clock and a shared clock; a fade cue stopped part
//! way (*Stop all*, *Panic*, a stop cue) leaves the sound where it had got
//! to. A timeline's seek past a move puts the sound where the move would
//! have (`timeline::chase_levels`), the rest of a move still under way
//! going on with the run's clock. A computer that joins a show network late
//! has the moves from the primary's heartbeat (`places_now`/`places_correct`).

use super::{ActiveCue, Engine, Param};
use crate::media::audio::PAN_CHANNELS;
use crate::media::audio::pan::{Method, Panner};
use crate::show::AudioOutputId;
use crate::show::{BusId, CueId, FadeCue, Panning, PartMove, Place, Placed, Show};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A cue's place once a fade cue has moved it.
pub struct LivePlace {
    /// x, y, z, spread (`Place::parts`).
    parts: [Param; 4],
    /// For each part, the fade cue (its instance) whose time its move keeps
    /// to, and where that time was at the last tick: two fade cues can move
    /// different parts at once (an x move under way, a z move begun later).
    owners: [Option<(u64, f64)>; 4],
}

impl LivePlace {
    fn from(p: Place) -> LivePlace {
        LivePlace {
            parts: p.parts().map(Param::new),
            owners: [None; 4],
        }
    }

    pub fn now(&self) -> Place {
        Place::from_parts([
            self.parts[0].value,
            self.parts[1].value,
            self.parts[2].value,
            self.parts[3].value,
        ])
    }

    /// Whether a fade cue here is moving any of it.
    pub(super) fn owned(&self) -> bool {
        self.owners.iter().any(Option::is_some)
    }

    /// Its ramps under way are the timeline run's that `clock` names.
    pub(super) fn follow(&mut self, clock: Option<(u64, f64)>) {
        for p in &mut self.parts {
            p.follow(clock);
        }
    }

    /// Each part's move, each with its own time and curve (for the heartbeat).
    fn moves(&self) -> [PartMove; 4] {
        self.parts.each_ref().map(|p| match p.ramp_parts() {
            Some((from, to, dur, curve)) => PartMove {
                from,
                to,
                dur,
                t: (dur - p.left()).max(0.0),
                curve,
            },
            None => PartMove::still(p.value),
        })
    }

    /// Each part on its way as `moves` say (a seek's chase, a heartbeat's).
    pub(super) fn moving(moves: [PartMove; 4]) -> Self {
        let mut lp = LivePlace::from(Place::from_parts(moves.map(|m| m.now())));
        for (p, m) in lp.parts.iter_mut().zip(moves) {
            let ok = [m.from, m.to].iter().all(|v| v.is_finite())
                && m.dur.is_finite()
                && m.t.is_finite();
            if ok && m.moving() {
                *p = Param::new(m.from);
                p.ramp_to(m.to, m.dur, m.curve);
                p.ramp_at(m.t.max(0.0));
            }
        }
        lp
    }
}

/// The speakers of a placed bus, set out for panning (worked out again only
/// when they, or how it pans, change).
struct Layout {
    key: (Placed, Vec<(u16, [f32; 3])>),
    panner: Panner,
    /// Each speaker's device channel, in the panner's order.
    channels: Vec<usize>,
    /// Counts its changes, so a cue's gains are worked out again.
    generation: u64,
    /// When it was worked out (VBAP's hull is worked out again at most
    /// every `REBUILD_EVERY` while a speaker is being dragged).
    built: Instant,
}

/// The least time between two workings-out of a VBAP layout (its hull is
/// the costly part; a speaker dragged changes it every frame).
const REBUILD_EVERY: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct Rooms {
    layouts: HashMap<BusId, Layout>,
    generations: u64,
}

impl Rooms {
    /// Bring each placed bus's layout up to date with the show.
    /// `channels`: how many channels the device of each audio output has
    /// here (None: not known); a speaker on a channel past them is left out
    /// (its sound would go nowhere, and its share of the power with it).
    fn sync(&mut self, show: &Show, channels: impl Fn(Option<AudioOutputId>) -> Option<usize>) {
        self.layouts.retain(|id, _| show.room_of(*id).is_some());
        let first = show.audio_outputs.first().map(|o| o.id);
        for b in &show.audio_buses {
            let Some((placed, speakers)) = show.room_of(b.id) else {
                continue;
            };
            let output = b
                .output
                .filter(|o| show.audio_outputs.iter().any(|x| x.id == *o))
                .or(first);
            let most = channels(output).unwrap_or(usize::MAX);
            let key = (
                placed.clone(),
                speakers
                    .iter()
                    .filter(|s| usize::from(s.channel) < most)
                    .map(|s| (s.channel, s.at))
                    .collect::<Vec<_>>(),
            );
            let old = self.layouts.get(&b.id);
            if old.is_some_and(|l| same_key(&l.key, &key)) {
                continue;
            }
            let method = match placed.panning {
                Panning::Vbap => Method::Vbap,
                Panning::Dbap | Panning::Other(_) => Method::Dbap {
                    rolloff_db: placed.rolloff_db,
                },
            };
            // (Asked again next tick, until it may be.)
            if method == Method::Vbap
                && key.1.len() > 3
                && old.is_some_and(|l| l.built.elapsed() < REBUILD_EVERY)
            {
                continue;
            }
            let at: Vec<[f32; 3]> = key.1.iter().map(|s| s.1).collect();
            self.generations += 1;
            self.layouts.insert(
                b.id,
                Layout {
                    channels: key.1.iter().map(|s| usize::from(s.0)).collect(),
                    panner: Panner::new(&at, method),
                    key,
                    generation: self.generations,
                    built: Instant::now(),
                },
            );
        }
    }
}

/// The same layout, a place that isn't a number included (NaN isn't equal
/// to itself: compared by bits, so a hand-edited NaN doesn't rebuild every tick).
fn same_key(a: &(Placed, Vec<(u16, [f32; 3])>), b: &(Placed, Vec<(u16, [f32; 3])>)) -> bool {
    a.0.panning == b.0.panning
        && a.0.rolloff_db.to_bits() == b.0.rolloff_db.to_bits()
        && a.1.len() == b.1.len()
        && a.1.iter().zip(&b.1).all(|(x, y)| {
            x.0 == y.0 && x.1.iter().zip(y.1).all(|(p, q)| p.to_bits() == q.to_bits())
        })
}

/// What a cue's voice was last panned with: its place (bits), its bus, the
/// bus's layout generation and the voice (a seek's new decoders are a new one).
pub(super) type PanSent = ([u32; 4], BusId, u64, u64);

/// A fade cue moves `t` (a cue on a placed bus, playing) to what `f.place`
/// says, from where it is now, keeping to the fade cue's (`instance`) time,
/// which began at `from`.
pub(super) fn fade(t: &mut ActiveCue, own: Option<Place>, f: &FadeCue, instance: u64, from: f64) {
    let now = match &t.live_place {
        Some(lp) => lp.now(),
        None => own.unwrap_or_default(),
    };
    let lp = t.live_place.get_or_insert_with(|| LivePlace::from(now));
    let from = from.max(0.0);
    // Only the parts it names: another fade's move of the rest goes on.
    for ((p, owner), to) in lp
        .parts
        .iter_mut()
        .zip(lp.owners.iter_mut())
        .zip(f.place.parts())
    {
        if let Some(to) = to.filter(|v| v.is_finite()) {
            p.ramp_to(to, f.duration, f.curve);
            if p.ramping() {
                p.ramp_at(from);
                *owner = Some((instance, from));
            } else {
                *owner = None;
            }
        }
    }
}

/// Whether a playing cue's place goes in the heartbeat (and is put as the
/// primary's says): a cue playing by itself, not stopping (a timeline's
/// clips are the chase's).
fn listed(a: &ActiveCue) -> bool {
    a.run.is_none() && a.outgoing_of.is_none() && !a.stopping
}

/// Pan one cue's voice by where its sound is now, over the speakers of the
/// bus the voice was made for (`Voice::bus`: a cue's bus edited while it
/// plays doesn't move its sound to another strip, so it pans by the one it
/// is in). Cheap when nothing changed (`pan_sent`). Called each tick, and
/// before a voice is let play (a start, a seek's new decoders), so its first
/// buffer is already where it is.
pub(super) fn pan_one(rooms: &Rooms, show: &Show, a: &mut ActiveCue) {
    let Some(v) = a.voice() else { return };
    let Some((bus, layout)) = v.bus().and_then(|b| rooms.layouts.get(&b).map(|l| (b, l))) else {
        if v.is_panned() {
            v.set_pan(None);
        }
        a.pan_sent = None;
        return;
    };
    // Its place: moved by a fade, else its own (a cue taken out of the show
    // while it plays keeps where it was).
    let own = show
        .cue(a.cue_id)
        .and_then(|c| c.kind.media())
        .map(|m| m.place.unwrap_or_default());
    let Some(place) = a.live_place.as_ref().map(LivePlace::now).or(own) else {
        return;
    };
    let key = (
        place.parts().map(f32::to_bits),
        bus,
        layout.generation,
        v.id(),
    );
    if a.pan_sent == Some(key) {
        return;
    }
    let mut by_speaker = [0.0f32; PAN_CHANNELS];
    let n = layout.panner.speakers().min(PAN_CHANNELS);
    layout
        .panner
        .gains(place.at, place.spread, &mut by_speaker[..n]);
    let mut by_channel = [0.0f32; PAN_CHANNELS];
    let mut width = 0;
    for (g, c) in by_speaker[..n].iter().zip(&layout.channels) {
        if *c < PAN_CHANNELS {
            by_channel[*c] = *g;
            width = width.max(c + 1);
        }
    }
    v.set_pan(Some(&by_channel[..width]));
    a.pan_sent = Some(key);
}

impl Engine {
    /// Move the sounds' places on and pan the placed cues' voices.
    pub(super) fn places_tick(&mut self, show: &Show, dt: f64) {
        let audio = &self.audio;
        self.rooms.sync(show, |o| {
            audio
                .device_status(o)
                .filter(|d| d.error.is_none())
                .map(|d| usize::from(d.channels))
        });
        let any_moved = self.active.iter().any(|a| a.live_place.is_some());
        if self.rooms.layouts.is_empty() && !any_moved {
            // Nothing is placed: a voice that was is let go of.
            for a in &mut self.active {
                a.pan_sent = None;
                if let Some(v) = a.voice()
                    && v.is_panned()
                {
                    v.set_pan(None);
                }
            }
            return;
        }
        let dt = if dt.is_finite() && !self.paused {
            dt.max(0.0)
        } else {
            0.0
        };
        let steps = self.buses.steps.clone();
        let owners: HashMap<u64, (f64, bool)> = self
            .active
            .iter()
            .map(|a| (a.instance, (a.elapsed, a.stopping)))
            .collect();
        for a in &mut self.active {
            if let Some(lp) = &mut a.live_place {
                for (p, owner) in lp.parts.iter_mut().zip(lp.owners.iter_mut()) {
                    match *owner {
                        Some((instance, last)) => match owners.get(&instance) {
                            // Stopping (a fade-out of it, *Stop all*): it stays here.
                            Some((_, true)) => {
                                p.hold_here();
                                *owner = None;
                            }
                            Some((t, false)) => {
                                p.ramp_at(*t);
                                *owner = Some((instance, *t));
                            }
                            // Gone: at its end if it got there, else where it was.
                            None => {
                                let len = p.ramp_parts().map_or(0.0, |r| r.2);
                                if last + 2.0 * dt.max(1.0 / 30.0) >= len {
                                    p.ramp_at(len);
                                } else {
                                    p.hold_here();
                                }
                                *owner = None;
                            }
                        },
                        // A move a seek left: with its run's clock.
                        None => {
                            if a.started {
                                p.step(dt, &steps);
                            }
                        }
                    }
                }
            }
            pan_one(&self.rooms, show, a);
        }
    }

    /// Where a playing cue's sound is in the room now (its own place, or
    /// where a fade moved it), if it is on a bus placed in the room.
    pub fn place_now(&self, show: &Show, cue: CueId) -> Option<Place> {
        let a = self.active.iter().rev().find(|a| a.cue_id == cue)?;
        let m = show.cue(cue)?.kind.media()?;
        show.place_of(m)?;
        Some(match &a.live_place {
            Some(lp) => lp.now(),
            None => m.place.unwrap_or_default(),
        })
    }

    /// Every playing cue's sound in the room on bus `bus`: (cue, where).
    pub fn places_on(&self, show: &Show, bus: BusId) -> Vec<(CueId, Place)> {
        let mut v = Vec::new();
        for a in &self.active {
            if a.stopping && a.volume.value <= crate::show::MIN_DB {
                continue;
            }
            let Some(m) = show.cue(a.cue_id).and_then(|c| c.kind.media()) else {
                continue;
            };
            if m.audio_bus != Some(bus) {
                continue;
            }
            let at = match &a.live_place {
                Some(lp) => lp.now(),
                None => m.place.unwrap_or_default(),
            };
            v.push((a.cue_id, at));
        }
        v
    }

    /// The moved places for the heartbeat: each cue a fade has moved.
    pub(super) fn places_now(&self) -> Vec<crate::net::play::PlaceNow> {
        let mut v: Vec<_> = self
            .active
            .iter()
            .filter(|a| listed(a))
            .filter_map(|a| {
                let lp = a.live_place.as_ref()?;
                let moves = lp.moves();
                Some(crate::net::play::PlaceNow {
                    cue: a.cue_id,
                    at: lp.now().parts(),
                    moves: moves.iter().any(PartMove::moving).then_some(moves),
                })
            })
            .collect();
        v.sort_by_key(|p| p.cue);
        v.dedup_by_key(|p| p.cue);
        v
    }

    /// Put the cues' places as the primary's heartbeat `s` (at shared time
    /// `now`) has them, where they differ and no fade here is moving them: a
    /// computer that joined after a move has the sound moved too.
    pub(super) fn places_correct(
        &mut self,
        show: &Show,
        s: &crate::net::play::PlayState,
        now: f64,
    ) -> Vec<String> {
        let mut done = Vec::new();
        for p in &s.places {
            if !p.at.iter().all(|v| v.is_finite()) {
                continue;
            }
            let since = (now - s.time).max(0.0);
            let moves = p.moves.map_or_else(
                || p.at.map(PartMove::still),
                |m| {
                    m.map(|m| PartMove {
                        t: m.t + since,
                        ..m
                    })
                },
            );
            for a in &mut self.active {
                if a.cue_id != p.cue || !listed(a) {
                    continue;
                }
                if a.live_place.as_ref().is_some_and(LivePlace::owned) {
                    continue;
                }
                let close = a.live_place.as_ref().is_some_and(|lp| {
                    let here = lp.now().parts();
                    here.iter().zip(p.at).all(|(h, t)| (h - t).abs() < 0.05)
                        && lp.moves().map(|m| m.to) == moves.map(|m| m.to)
                });
                if close {
                    continue;
                }
                a.live_place = Some(LivePlace::moving(moves));
                let name = show
                    .cue(p.cue)
                    .map_or_else(|| "?".to_string(), |c| c.number.clone());
                done.push(format!(
                    "cue {name}'s sound at {:.1}, {:.1}, {:.1}",
                    p.at[0], p.at[1], p.at[2]
                ));
            }
        }
        // Moved here, but the primary has it at its own place (put back, or
        // played again): back to its own place, as a bus goes back to its level.
        for a in &mut self.active {
            if !listed(a)
                || s.places.iter().any(|p| p.cue == a.cue_id)
                || a.live_place.as_ref().is_none_or(LivePlace::owned)
            {
                continue;
            }
            a.live_place = None;
            let name = show
                .cue(a.cue_id)
                .map_or_else(|| "?".to_string(), |c| c.number.clone());
            done.push(format!("cue {name}'s sound back at its own place"));
        }
        done
    }
}

#[cfg(test)]
#[path = "place_tests.rs"]
mod tests;
