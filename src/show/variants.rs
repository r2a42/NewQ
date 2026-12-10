//! Content variants: one show, several versions of its content, switched in
//! one place (WATCHOUT's content sets, disguise's variables).
//!
//! The show has named **variant sets** (`Show::variants`: "Language" with the
//! choices English, French and German), each with one choice in use
//! (`VariantSet::active`). A video, sound, still or text cue can follow one
//! set (`Cue::variants`) and give its own file (or, a text, its words) for
//! some of the set's choices; for a choice it gives nothing for it plays its
//! own, as it always did.
//!
//! **One set per cue.** A cue that followed two sets would need a file for
//! every pair of choices (three languages by two sessions is six files), a
//! grid nobody fills in, and a rule for which set wins where one is missing.
//! One set keeps a cue one row per choice; a show that needs both makes a
//! set of the pairs it uses.
//!
//! **Nothing on stage changes by itself.** The choice is taken when a cue
//! starts (`Cue::played`, the engine's `ActiveCue::choice`): a cue already
//! playing when the choice changes plays on with what it started with, until
//! it is fired again. A theatre's answer: a switch made in a hurry never cuts
//! a picture or a sound in the middle.
//!
//! Every alternative file is the show's media (`Show::variant_paths`): it
//! travels to the other computers, is listed, found, collected and counted
//! missing as a cue's file is. Neither alternative files nor words are a
//! template's or pasted as properties: like the file, they are a cue's own.
//!
//! In the file: `variants` on the show and on a cue, both unwritten when
//! there are none, so an older show is read and written byte for byte.
//! A later NewQ's fields are kept (`extra`); an unreadable value reads as
//! none (`compat::lenient`), so a show always loads.

use super::{Cue, CueKind, Show, compat};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A named set of choices, one of them in use.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VariantSet {
    /// Never reused within a show (cues and control cues name it by this).
    pub id: u32,
    pub name: String,
    /// In the order they are offered. A set always has at least one.
    #[serde(default, deserialize_with = "compat::lenient_vec")]
    pub choices: Vec<VariantChoice>,
    /// The choice in use (its id). One that isn't among the choices is read
    /// as the first (`VariantSet::active_choice`).
    #[serde(default)]
    pub active: u32,
    /// What a later NewQ wrote here that this one doesn't know.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One of a set's choices ("French").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VariantChoice {
    /// Unique in the whole show (a set's and a choice's ids never meet).
    pub id: u32,
    pub name: String,
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// What a cue plays for some of its set's choices.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CueVariants {
    /// The set it follows (`VariantSet::id`).
    pub set: u32,
    /// A video's, sound's or still's file for a choice (by its id). A choice
    /// not here plays the cue's own file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<u32, PathBuf>,
    /// A text's words for a choice. A choice not here shows the cue's own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub words: BTreeMap<u32, String>,
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl CueVariants {
    pub fn following(set: u32) -> CueVariants {
        CueVariants {
            set,
            ..Default::default()
        }
    }

    /// The alternative file for a choice, if one is given.
    pub fn file(&self, choice: u32) -> Option<&PathBuf> {
        self.files
            .get(&choice)
            .filter(|f| !f.as_os_str().is_empty())
    }

    /// The alternative words for a choice, if any are given.
    pub fn words_for(&self, choice: u32) -> Option<&String> {
        self.words.get(&choice).filter(|w| !w.is_empty())
    }

    /// Nothing given for any choice (still following its set).
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.files.values().all(|f| f.as_os_str().is_empty())
            && self.words.values().all(String::is_empty)
    }
}

/// What a kind of cue can vary: its file, its words, or nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Varies {
    File,
    Words,
}

/// Whether a cue can follow a set, and what of it varies: a video (not an
/// image sequence: its frames are a folder, not a file), a sound, a still,
/// and a text that shows its own words (not a clock or a timer).
pub fn varies(kind: &CueKind) -> Option<Varies> {
    match kind {
        CueKind::Video(m) if m.sequence.is_none() => Some(Varies::File),
        CueKind::Audio(_) | CueKind::Image(_) => Some(Varies::File),
        CueKind::Text(t) if t.source.is_static() => Some(Varies::Words),
        _ => None,
    }
}

impl VariantSet {
    /// The choice in use: `active` when it is one of the choices, else the first.
    pub fn active_choice(&self) -> Option<u32> {
        if self.choices.iter().any(|c| c.id == self.active) {
            Some(self.active)
        } else {
            self.choices.first().map(|c| c.id)
        }
    }

    pub fn choice(&self, id: u32) -> Option<&VariantChoice> {
        self.choices.iter().find(|c| c.id == id)
    }

    pub fn choice_name(&self, id: u32) -> &str {
        self.choice(id).map_or("?", |c| c.name.as_str())
    }

    /// A choice named so (any case, spaces around ignored), or by its number
    /// in the list from 1 ("2" is the second): what OSC and the web remote say.
    pub fn choice_called(&self, said: &str) -> Option<u32> {
        let said = said.trim();
        if let Some(c) = self
            .choices
            .iter()
            .find(|c| c.name.trim().eq_ignore_ascii_case(said))
        {
            return Some(c.id);
        }
        let n: usize = said.parse().ok()?;
        self.choices.get(n.checked_sub(1)?).map(|c| c.id)
    }
}

impl Cue {
    /// The set this cue follows, if any.
    pub fn follows(&self) -> Option<u32> {
        self.variants.as_ref().map(|v| v.set)
    }

    /// The cue as it plays with `choice` of its set: its own file and words
    /// unless it gives others for that choice (then a copy with them in place;
    /// a text's styled ranges are its own words', so the copy has none).
    /// Borrowed when nothing changes, so a show without variants costs nothing.
    pub fn played(&self, choice: Option<u32>) -> Cow<'_, Cue> {
        let (Some(v), Some(choice)) = (&self.variants, choice) else {
            return Cow::Borrowed(self);
        };
        match varies(&self.kind) {
            Some(Varies::File) => match v.file(choice) {
                Some(f) if self.kind.media().is_some_and(|m| &m.file != f) => {
                    let mut c = self.clone();
                    if let Some(m) = c.kind.media_mut() {
                        m.file = f.clone();
                    }
                    Cow::Owned(c)
                }
                _ => Cow::Borrowed(self),
            },
            Some(Varies::Words) => match (v.words_for(choice), &self.kind) {
                (Some(w), CueKind::Text(t)) if &t.text != w => {
                    let mut c = self.clone();
                    if let CueKind::Text(t) = &mut c.kind {
                        t.text = w.clone();
                        t.spans.clear();
                    }
                    Cow::Owned(c)
                }
                _ => Cow::Borrowed(self),
            },
            None => Cow::Borrowed(self),
        }
    }
}

impl Show {
    pub fn variant_set(&self, id: u32) -> Option<&VariantSet> {
        self.variants.iter().find(|s| s.id == id)
    }

    pub fn variant_set_mut(&mut self, id: u32) -> Option<&mut VariantSet> {
        self.variants.iter_mut().find(|s| s.id == id)
    }

    /// A set named so (any case, spaces around ignored), or by its number in
    /// the list from 1.
    pub fn variant_set_called(&self, said: &str) -> Option<u32> {
        let said = said.trim();
        if let Some(s) = self
            .variants
            .iter()
            .find(|s| s.name.trim().eq_ignore_ascii_case(said))
        {
            return Some(s.id);
        }
        let n: usize = said.parse().ok()?;
        self.variants.get(n.checked_sub(1)?).map(|s| s.id)
    }

    /// The choice in use of a set, as the show says.
    pub fn active_choice(&self, set: u32) -> Option<u32> {
        self.variant_set(set)?.active_choice()
    }

    /// The choice in use of the set a cue follows, as the show says (the
    /// engine may be a moment ahead of the show: `Engine::choice_for`).
    pub fn choice_for(&self, cue: &Cue) -> Option<u32> {
        self.active_choice(cue.follows()?)
    }

    /// Put `choice` in use for `set`. False when it is already, or either
    /// isn't the show's.
    pub fn choose(&mut self, set: u32, choice: u32) -> bool {
        let Some(s) = self.variant_set_mut(set) else {
            return false;
        };
        if s.choice(choice).is_none() || s.active == choice {
            return false;
        }
        s.active = choice;
        true
    }

    /// Every choice in use, by set (`(set, choice)`).
    pub fn choices_in_use(&self) -> Vec<(u32, u32)> {
        self.variants
            .iter()
            .filter_map(|s| Some((s.id, s.active_choice()?)))
            .collect()
    }

    /// An id no set or choice has.
    fn next_variant_id(&self) -> u32 {
        self.variants
            .iter()
            .flat_map(|s| std::iter::once(s.id).chain(s.choices.iter().map(|c| c.id)))
            .max()
            .map_or(1, |m| m.saturating_add(1))
    }

    /// A new set with two choices, at the end; its id.
    pub fn add_variant_set(&mut self) -> u32 {
        let id = self.next_variant_id();
        let n = self.variants.len() + 1;
        let name = (n..)
            .map(|n| format!("Set {n}"))
            .find(|name| !self.variants.iter().any(|s| &s.name == name))
            .unwrap_or_default();
        let choice = |id: u32, name: &str| VariantChoice {
            id,
            name: name.to_string(),
            extra: Default::default(),
        };
        self.variants.push(VariantSet {
            id,
            name,
            choices: vec![choice(id + 1, "Choice A"), choice(id + 2, "Choice B")],
            active: id + 1,
            extra: Default::default(),
        });
        id
    }

    /// A new choice at the end of a set; its id.
    pub fn add_variant_choice(&mut self, set: u32) -> Option<u32> {
        let id = self.next_variant_id();
        let s = self.variant_set_mut(set)?;
        let name = (s.choices.len() + 1..)
            .map(|n| format!("Choice {n}"))
            .find(|name| !s.choices.iter().any(|c| &c.name == name))
            .unwrap_or_default();
        s.choices.push(VariantChoice {
            id,
            name,
            extra: Default::default(),
        });
        Some(id)
    }

    /// Take a set out, and with it what every cue gave for its choices (the
    /// cues play their own files again).
    pub fn remove_variant_set(&mut self, set: u32) {
        self.variants.retain(|s| s.id != set);
        for c in &mut self.cues {
            if c.follows() == Some(set) {
                c.variants = None;
            }
        }
    }

    /// Take a choice out of its set (never the last), and what the cues gave
    /// for it. The one in use moves to the first when it was this one.
    pub fn remove_variant_choice(&mut self, set: u32, choice: u32) -> bool {
        let Some(s) = self.variant_set_mut(set) else {
            return false;
        };
        if s.choices.len() < 2 || s.choice(choice).is_none() {
            return false;
        }
        s.choices.retain(|c| c.id != choice);
        if s.active == choice {
            s.active = s.choices[0].id;
        }
        for c in &mut self.cues {
            if let Some(v) = &mut c.variants
                && v.set == set
            {
                v.files.remove(&choice);
                v.words.remove(&choice);
            }
        }
        true
    }

    /// The alternative files the cues give, each once, in the cues' order
    /// (the manifest, the Media manager, Collect, the missing count). A file
    /// that is also some cue's own is listed here as well: callers that list
    /// both leave out the repeat.
    pub fn variant_paths(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for c in &self.cues {
            let Some(v) = &c.variants else { continue };
            if varies(&c.kind) != Some(Varies::File) {
                continue;
            }
            for f in v.files.values().filter(|f| !f.as_os_str().is_empty()) {
                if !out.contains(f) {
                    out.push(f.clone());
                }
            }
        }
        out
    }

    /// Every alternative file, to be pointed elsewhere (made relative or
    /// absolute, relinked, collected).
    pub fn variant_paths_mut(&mut self) -> impl Iterator<Item = &mut PathBuf> {
        self.cues
            .iter_mut()
            .filter_map(|c| c.variants.as_mut())
            .flat_map(|v| v.files.values_mut())
            .filter(|f| !f.as_os_str().is_empty())
    }

    /// The cues giving each alternative file, in words, with the choice
    /// ("“2 Backdrop” (French)"): one
    /// row per file in the Media manager.
    pub fn variant_files(&self) -> Vec<(PathBuf, Vec<String>)> {
        self.variant_paths()
            .into_iter()
            .map(|f| {
                let mut uses = Vec::new();
                for c in &self.cues {
                    let Some(v) = &c.variants else { continue };
                    for (choice, file) in &v.files {
                        if file == &f {
                            let set = self.variant_set(v.set);
                            let choice = set.map_or("?", |s| s.choice_name(*choice));
                            let cue = format!("{} {}", c.number, c.name);
                            uses.push(format!("\u{201c}{}\u{201d} ({choice})", cue.trim()));
                        }
                    }
                }
                (f, uses)
            })
            .collect()
    }

    /// Repair a loaded show: sets and choices with ids that repeat are given
    /// new ones (a hand-edited file), and a cue following a set the show
    /// doesn't have keeps what it gave (it plays its own file).
    pub(super) fn sanitize_variants(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let mut next = self.next_variant_id();
        for s in &mut self.variants {
            if !seen.insert(s.id) {
                s.id = next;
                next += 1;
            }
            for c in &mut s.choices {
                if !seen.insert(c.id) {
                    c.id = next;
                    next += 1;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "variants_tests.rs"]
mod variants_tests;
