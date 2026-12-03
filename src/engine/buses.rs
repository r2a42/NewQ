//! The buses' levels as the show plays (`show::buses`): each bus is at its own
//! level (`AudioBus::level_db`, followed as it is edited) until a fade cue
//! moves it; then it keeps the level it was faded to, after the fade cue has
//! ended and through *Stop all*, until another fade cue moves it, it is put
//! back (`Engine::reset_bus`) or the show is opened again. Each tick the
//! mixer is given the show's buses and processing (`AudioOut::set_mixing`,
//! cheap when nothing changed) and each bus's level.

use super::{Engine, Param};
use crate::media::audio::MixPlan;
use crate::show::{BusId, FadeCue, Show, db_to_gain};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct BusLevels {
    levels: HashMap<BusId, BusLevel>,
}

struct BusLevel {
    param: Param,
    /// A fade cue has moved it: it no longer follows the show's level.
    faded: bool,
}

impl BusLevels {
    pub(super) fn clear(&mut self) {
        self.levels.clear();
    }
}

impl Engine {
    /// Step the buses' fades by `dt` and give the mixer the show's buses,
    /// processing and levels.
    pub(super) fn buses_tick(&mut self, show: &Show, dt: f64) {
        self.sync_mixing(show);
        if show.audio_buses.is_empty() && self.buses.levels.is_empty() {
            return;
        }
        self.buses
            .levels
            .retain(|id, _| show.audio_buses.iter().any(|b| b.id == *id));
        // Paused, a bus's fade stands, as its fade cue's time does.
        let dt = if dt.is_finite() && !self.paused {
            dt.max(0.0)
        } else {
            0.0
        };
        for b in &show.audio_buses {
            let l = self.buses.levels.entry(b.id).or_insert_with(|| BusLevel {
                param: Param::level(b.level_db),
                faded: false,
            });
            if !l.faded && !l.param.ramping() {
                l.param.value = b.level_db;
            }
            l.param.advance(dt);
            self.audio.set_bus(b.id, db_to_gain(l.param.value), b.mute);
        }
    }

    /// Give the mixer the show's buses and processing (cheap when nothing
    /// changed): before a cue can be got ready or started, so a voice is
    /// made for its bus (and its bus's device) from the first.
    pub(super) fn sync_mixing(&mut self, show: &Show) {
        self.audio.set_mixing(&MixPlan::of(show));
    }

    /// A fade cue moves bus `id`'s level to its `volume_db` over its time
    /// and curve. False if the show has no such bus or the cue sets no level.
    pub(super) fn bus_fade(&mut self, show: &Show, id: BusId, f: &FadeCue) -> bool {
        let (Some(bus), Some(to)) = (show.bus(id), f.volume_db) else {
            return false;
        };
        if !to.is_finite() {
            return false;
        }
        let l = self.buses.levels.entry(id).or_insert_with(|| BusLevel {
            param: Param::level(bus.level_db),
            faded: false,
        });
        l.faded = true;
        l.param.ramp_to(to, f.duration, f.curve);
        true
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
