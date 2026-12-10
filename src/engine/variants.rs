//! Content variants in the engine (`show::variants`): which choice a cue
//! starts with, and a switch made everywhere at once.
//!
//! A cue takes the choice in use when it starts (`start_with`, kept on
//! `ActiveCue::choice`) and plays that file to its end: a switch never
//! touches what is playing. What is got ready ahead (`update_preload`) is
//! the choice in use, so a preload made for another is let go and the new
//! file got ready.
//!
//! The choice in use is the show's (`VariantSet::active`), saved with it,
//! unless the engine has been told of a switch the show hasn't taken yet
//! (`chosen`): a "Set Language" control cue runs inside a GO, before the app
//! can change the show, and what it continues into must already play the new
//! choice. Each switch is also handed to the app as `ShowEdit::Choose`, so the
//! show (and the file saved, and the display computers' copies) follow.
//!
//! On a show network's primary a switch made by hand (the top bar, Settings,
//! OSC, the web remote) is a command (`Command::Choose`), done at the same
//! shared time on every computer and in order with the GOs around it: a GO
//! pressed right after a switch plays the new file everywhere, even on a
//! computer whose copy of the show hasn't arrived yet. A follower never
//! switches by itself (`gated`).

use super::{Engine, ShowEdit};
use crate::net::play::Command;
use crate::show::{Cue, Show};
use std::borrow::Cow;

impl Engine {
    /// The choice of the set `cue` follows that a cue started now plays: a
    /// switch the engine was told of, else the show's.
    pub fn choice_for(&self, show: &Show, cue: &Cue) -> Option<u32> {
        let set = cue.follows()?;
        self.choice_in(show, set)
    }

    /// The choice in use of `set`, as the engine plays it.
    pub fn choice_in(&self, show: &Show, set: u32) -> Option<u32> {
        let s = show.variant_set(set)?;
        self.chosen
            .get(&set)
            .copied()
            .filter(|c| s.choice(*c).is_some())
            .or_else(|| s.active_choice())
    }

    /// `cue` as a cue started now plays it (`Cue::played`).
    pub fn played<'a>(&self, show: &Show, cue: &'a Cue) -> Cow<'a, Cue> {
        cue.played(self.choice_for(show, cue))
    }

    /// `cue` as its playing instance `instance` plays it: with the choice it
    /// started with (a cue not playing: the choice in use).
    pub fn played_by<'a>(&self, show: &Show, cue: &'a Cue, instance: u64) -> Cow<'a, Cue> {
        match self.active.iter().find(|a| a.instance == instance) {
            Some(a) => cue.played(a.choice),
            None => self.played(show, cue),
        }
    }

    /// Switch `set` to `choice` (by hand: the top bar, Settings, OSC, the web
    /// remote). On a show network's primary it is sent to every computer and
    /// done at the same shared time; a follower leaves it to the primary.
    /// Nothing playing changes; cues started from now play the new choice.
    pub fn choose(&mut self, show: &Show, set: u32, choice: u32) {
        if show
            .variant_set(set)
            .is_none_or(|s| s.choice(choice).is_none())
        {
            return;
        }
        self.asked.insert(set, choice);
        if self.gated(|_| Command::Choose { set, choice }) {
            return;
        }
        self.set_choice(show, set, choice);
    }

    /// Switch now, on this computer (a command's arrival, a control cue).
    pub(super) fn set_choice(&mut self, show: &Show, set: u32, choice: u32) {
        let Some(s) = show.variant_set(set) else {
            log::debug!("variant set {set} isn't the show's: nothing switched");
            return;
        };
        if s.choice(choice).is_none() {
            log::debug!("choice {choice} isn't in {}: nothing switched", s.name);
            return;
        }
        if self.choice_in(show, set) != Some(choice) {
            log::info!("{}: {} from now on", s.name, s.choice_name(choice));
        }
        self.chosen.insert(set, choice);
        self.asked.insert(set, choice);
        self.edits.push(ShowEdit::Choose(set, choice));
    }

    /// The app, each pass on a computer that isn't following (alone, or a
    /// primary): a choice the show has that the engine doesn't (an undo, a
    /// show opened, a choice made in Settings or the top bar) is switched to
    /// as any switch is, so the display computers switch too. A switch already
    /// asked for and not yet done isn't asked again.
    ///
    /// A set seen for the first time (a show opened, a set made) is taken as
    /// the show has it, on every computer: from then on the engine's choice
    /// changes only by a switch (a command, a control cue) or the primary's
    /// heartbeat, never by the show's copy arriving, so a primary and its
    /// followers never read different choices while a switch is on its way.
    pub fn follow_show_choices(&mut self, show: &Show) {
        for (set, choice) in show.choices_in_use() {
            if let std::collections::btree_map::Entry::Vacant(e) = self.chosen.entry(set) {
                e.insert(choice);
                self.asked.entry(set).or_insert(choice);
                continue;
            }
            if self.net_follows() {
                continue;
            }
            let wanted = self
                .asked
                .get(&set)
                .copied()
                .or_else(|| self.chosen.get(&set).copied());
            if wanted != Some(choice) {
                self.choose(show, set, choice);
            }
        }
    }

    /// A follower, in step with the primary: the choices it plays
    /// (`PlayState::choices`), each of a set and a choice this show has.
    pub fn take_choices(&mut self, show: &Show, choices: &[(u32, u32)]) {
        for &(set, choice) in choices {
            if show
                .variant_set(set)
                .is_some_and(|s| s.choice(choice).is_some())
                && self.chosen.get(&set) != Some(&choice)
            {
                log::info!("show network: the primary's variant choice taken");
                self.chosen.insert(set, choice);
                self.asked.insert(set, choice);
            }
        }
    }

    /// Forget the switches: a new show (its own choices are what play).
    pub(super) fn forget_choices(&mut self) {
        self.chosen.clear();
        self.asked.clear();
    }
}
