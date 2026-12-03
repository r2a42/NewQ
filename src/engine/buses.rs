//! The buses' levels as the show plays (`show::buses`): each bus is at its own
//! level (`AudioBus::level_db`, followed as it is edited) until a fade cue
//! moves it; then it keeps the level it was faded to until another fade cue
//! moves it, it is put back (`Engine::reset_bus`) or the show is opened
//! again. A fade's ramp keeps to its fade cue's own time (`ActiveCue::elapsed`:
//! it stands while the show is paused, follows a timeline's clock and a
//! shared clock), as a screen's move does; a fade cue stopped part way
//! (*Stop all*, *Panic*, a stop cue) leaves its bus where it had got to. A
//! timeline's seek past a bus fade leaves the bus as the fade would have
//! (`chase_buses`). Each tick the mixer is given the show's buses and
//! processing (`AudioOut::set_mixing`, cheap when nothing changed) and each
//! bus's level.

use super::{ClockSteps, Engine, Param};
use crate::media::audio::MixPlan;
use crate::show::{BusId, FadeCue, Show, db_to_gain};
use crate::timeline::chase::Chase;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct BusLevels {
    levels: HashMap<BusId, BusLevel>,
    /// How far each timeline run's clock moved this tick (`tick_inner`'s).
    pub(super) steps: ClockSteps,
}

struct BusLevel {
    param: Param,
    /// A fade cue has moved it: it no longer follows the show's level.
    faded: bool,
    /// The fade cue (its instance) whose time its ramp keeps to, and where
    /// that time was at the last tick.
    owner: Option<(u64, f64)>,
}

impl BusLevel {
    fn new(db: f32) -> BusLevel {
        BusLevel {
            param: Param::level(db),
            faded: false,
            owner: None,
        }
    }
}

impl BusLevels {
    pub(super) fn clear(&mut self) {
        self.levels.clear();
    }
}

impl Engine {
    /// Move the buses' fades on and give the mixer the show's buses,
    /// processing and levels.
    pub(super) fn buses_tick(&mut self, show: &Show, dt: f64) {
        self.sync_mixing(show);
        if show.audio_buses.is_empty() && self.buses.levels.is_empty() {
            return;
        }
        self.buses
            .levels
            .retain(|id, _| show.audio_buses.iter().any(|b| b.id == *id));
        let dt = if dt.is_finite() && !self.paused {
            dt.max(0.0)
        } else {
            0.0
        };
        let steps = std::mem::take(&mut self.buses.steps);
        for b in &show.audio_buses {
            let l = self
                .buses
                .levels
                .entry(b.id)
                .or_insert_with(|| BusLevel::new(b.level_db));
            if !l.faded && !l.param.ramping() {
                l.param.value = b.level_db;
            }
            match l.owner {
                Some((instance, last)) => {
                    let cue = self
                        .active
                        .iter()
                        .find(|a| a.instance == instance)
                        .map(|a| (a.elapsed, a.stopping));
                    match cue {
                        // Stopping (a fade-out of it, *Stop all*): it stays here.
                        Some((_, true)) => {
                            l.param.hold_here();
                            l.owner = None;
                        }
                        // Its fade at the cue's own time.
                        Some((t, false)) => {
                            l.param.ramp_at(t);
                            l.owner = Some((instance, t));
                        }
                        // Gone: at its end if it got there (the tick it ended
                        // in is the one after the last seen), else stopped
                        // part way, and it stays where it was.
                        None => {
                            let len = l.param.ramp_parts().map_or(0.0, |r| r.2);
                            if last + 2.0 * dt.max(1.0 / 30.0) >= len {
                                l.param.ramp_at(len);
                            } else {
                                l.param.hold_here();
                            }
                            l.owner = None;
                        }
                    }
                }
                // A ramp a seek left (`chase_buses`): with its run's clock.
                None => l.param.step(dt, &steps),
            }
            self.audio.set_bus(b.id, db_to_gain(l.param.value), b.mute);
        }
    }

    /// Fade cue `instance` (started `from` seconds into its time) moves bus
    /// `id`'s level to its `volume_db` over its time and curve. False if the
    /// show has no such bus or the cue sets no level.
    pub(super) fn bus_fade(
        &mut self,
        show: &Show,
        id: BusId,
        f: &FadeCue,
        instance: u64,
        from: f64,
    ) -> bool {
        let (Some(bus), Some(to)) = (show.bus(id), f.volume_db) else {
            return false;
        };
        if !to.is_finite() {
            return false;
        }
        let l = self
            .buses
            .levels
            .entry(id)
            .or_insert_with(|| BusLevel::new(bus.level_db));
        l.faded = true;
        l.param.ramp_to(to, f.duration, f.curve);
        if l.param.ramping() {
            let from = from.max(0.0);
            l.param.ramp_at(from);
            l.owner = Some((instance, from));
        } else {
            l.owner = None;
        }
        true
    }

    /// A timeline's seek: each bus a fade cue before the new place moved is
    /// where that fade leaves it, the rest of a fade still under way going on
    /// with the run's clock (`clock`: its instance and where it is).
    pub(super) fn chase_buses(&mut self, show: &Show, ch: &Chase, clock: Option<(u64, f64)>) {
        for (id, (now, to, left, curve)) in &ch.buses {
            let Some(bus) = show.bus(*id) else { continue };
            let l = self
                .buses
                .levels
                .entry(*id)
                .or_insert_with(|| BusLevel::new(bus.level_db));
            l.faded = true;
            l.owner = None;
            l.param = Param::level(*now);
            l.param.ramp_to(*to, *left, *curve);
            l.param.follow(clock);
        }
    }

    /// Give the mixer the show's buses and processing (cheap when nothing
    /// changed): before a cue can be got ready or started, so a voice is
    /// made for its bus (and its bus's device) from the first.
    pub(super) fn sync_mixing(&mut self, show: &Show) {
        self.audio.set_mixing(&MixPlan::of(show));
    }

    /// Where bus `id`'s level is now (dB), as the engine has it.
    pub fn bus_level(&self, id: BusId) -> Option<f32> {
        self.buses.levels.get(&id).map(|l| l.param.value)
    }

    /// Whether a fade cue has moved bus `id` from its own level.
    pub fn bus_faded(&self, id: BusId) -> bool {
        self.buses.levels.get(&id).is_some_and(|l| l.faded)
    }

    /// Put bus `id` back at its own level, at once.
    pub fn reset_bus(&mut self, id: BusId) {
        self.buses.levels.remove(&id);
    }
}

#[cfg(test)]
#[path = "buses_tests.rs"]
mod tests;
