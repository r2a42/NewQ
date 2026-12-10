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

    /// A choice as a remote says it (`called`).
    pub fn choice_called(&self, said: &str) -> Option<u32> {
        called_or_id(&self.choices, |c| &c.name, |c| c.id, said).map(|c| c.id)
    }
}

/// An item as a remote says it: `#2` is the second in the list (a place,
/// never a name); otherwise its name, any case, spaces around ignored; and
/// only when no name is that, a plain number is a place (`2` is the second
/// unless something is called "2"). OSC's whole-number argument and the web
/// page always say a place (`#n`).
fn called<'a, T>(items: &'a [T], name: impl Fn(&T) -> &str, said: &str) -> Option<&'a T> {
    let said = said.trim();
    let place = |n: &str| -> Option<&'a T> {
        let n: usize = n.trim().parse().ok()?;
        items.get(n.checked_sub(1)?)
    };
    if let Some(n) = said.strip_prefix('#') {
        return place(n);
    }
    items
        .iter()
        .find(|i| name(i).trim().eq_ignore_ascii_case(said))
        .or_else(|| place(said))
}

/// `called`, and `@<id>` names an item by its id (what the web page sends:
/// a set or choice taken out between its look and its click switches
/// nothing rather than a neighbour).
fn called_or_id<'a, T>(
    items: &'a [T],
    name: impl Fn(&T) -> &str,
    id: impl Fn(&T) -> u32,
    said: &str,
) -> Option<&'a T> {
    match said.trim().strip_prefix('@') {
        Some(n) => {
            let n: u32 = n.trim().parse().ok()?;
            items.iter().find(|i| id(i) == n)
        }
        None => called(items, name, said),
    }
}

/// `wanted`, or `wanted (2)`, `wanted (3)`… the first no name in `taken` is
/// (any case).
pub fn unique_name(taken: &[&str], wanted: &str) -> String {
    let free = |n: &str| {
        !taken
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case(n.trim()))
    };
    if free(wanted) {
        return wanted.to_string();
    }
    (2..)
        .map(|k| format!("{} ({k})", wanted.trim()))
        .find(|n| free(n))
        .unwrap_or_default()
}

impl Cue {
    /// The set this cue follows, if any.
    pub fn follows(&self) -> Option<u32> {
        self.variants.as_ref().map(|v| v.set)
    }

    /// The cue as it plays with `choice` of its set: a copy with the file (or
    /// words) of that choice in place, its own where it gives none (a text's
    /// styled ranges are its own words', so alternative words have none). The
    /// copy follows no set any more (`variants` None): what is resolved is never
    /// resolved again with another choice (a playing clip's length, carried on
    /// a timeline). Borrowed when the cue follows no set or has no choice to
    /// play, so a show without variants costs nothing.
    pub fn played(&self, choice: Option<u32>) -> Cow<'_, Cue> {
        let (Some(v), Some(choice)) = (&self.variants, choice) else {
            return Cow::Borrowed(self);
        };
        let Some(varies) = varies(&self.kind) else {
            return Cow::Borrowed(self);
        };
        let mut c = self.clone();
        c.variants = None;
        match varies {
            Varies::File => {
                if let (Some(f), Some(m)) = (v.file(choice), c.kind.media_mut()) {
                    m.file = f.clone();
                }
            }
            Varies::Words => {
                if let (Some(w), CueKind::Text(t)) = (v.words_for(choice), &mut c.kind) {
                    t.text = w.clone();
                    t.spans.clear();
                }
            }
        }
        Cow::Owned(c)
    }

    /// The file the cue plays with `choice`, when that is another than its
    /// own: what the cue list, its pictures and the lengths read, with no copy
    /// of the cue.
    pub fn played_file(&self, choice: Option<u32>) -> Option<&PathBuf> {
        let (v, choice) = (self.variants.as_ref()?, choice?);
        (varies(&self.kind) == Some(Varies::File))
            .then(|| v.file(choice))
            .flatten()
    }
}

impl Show {
    pub fn variant_set(&self, id: u32) -> Option<&VariantSet> {
        self.variants.iter().find(|s| s.id == id)
    }

    pub fn variant_set_mut(&mut self, id: u32) -> Option<&mut VariantSet> {
        self.variants.iter_mut().find(|s| s.id == id)
    }

    /// A set as a remote says it (`called`).
    pub fn variant_set_called(&self, said: &str) -> Option<u32> {
        called_or_id(&self.variants, |s| &s.name, |s| s.id, said).map(|s| s.id)
    }

    /// Whether another set than `set` is called `name` (any case).
    pub fn set_name_taken(&self, set: u32, name: &str) -> bool {
        self.variants
            .iter()
            .any(|s| s.id != set && s.name.trim().eq_ignore_ascii_case(name.trim()))
    }

    /// Whether another choice of `set` than `choice` is called `name`.
    pub fn choice_name_taken(&self, set: u32, choice: u32, name: &str) -> bool {
        self.variant_set(set).is_some_and(|s| {
            s.choices
                .iter()
                .any(|c| c.id != choice && c.name.trim().eq_ignore_ascii_case(name.trim()))
        })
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

    /// The highest id a set or choice has now.
    fn variant_ids_in_use(&self) -> Option<u32> {
        self.variants
            .iter()
            .flat_map(|s| std::iter::once(s.id).chain(s.choices.iter().map(|c| c.id)))
            .max()
    }

    /// The highest id ever given (`variant_high` once one above every id
    /// now was taken out, so it is never given again).
    fn variant_high_water(&self) -> u32 {
        self.variant_ids_in_use()
            .unwrap_or(0)
            .max(self.variant_high.unwrap_or(0))
    }

    /// `n` ids no set or choice has had, the first of them: past `u32::MAX`
    /// the ids are numbered afresh from 1 (`renumber_variants`) first.
    /// (Its second part: the ids numbered afresh, old to new, when that was
    /// done; a caller holding an id looks it up there.)
    fn next_variant_ids(&mut self, n: u32) -> (u32, Option<std::collections::HashMap<u32, u32>>) {
        let renumbered = self
            .variant_high_water()
            .checked_add(n)
            .is_none()
            .then(|| self.renumber_variants());
        let first = self.variant_high_water().saturating_add(1);
        // (Derived from the ids again once they are there.)
        self.variant_high = None;
        (first, renumbered)
    }

    /// Keep `other`'s highest id ever given, when it is above this show's
    /// (an undo putting back an older show: an id given since is never given
    /// again).
    pub fn keep_variant_high_of(&mut self, other: &Show) {
        let high = other.variant_high_water();
        if high > self.variant_high_water() {
            self.variant_high = Some(high);
        }
    }

    /// Before taking ids out: keep the highest ever given, when the ones
    /// left won't show it.
    fn keep_variant_high(&mut self, before: u32) {
        let left = self.variant_ids_in_use().unwrap_or(0);
        self.variant_high = (before > left).then_some(before);
    }

    /// Number every set and choice afresh from 1, in the order they are
    /// listed, and what names them (cues, Set variant cues) with them; the
    /// map from the old ids to the new. Where an old id was held twice (a
    /// hand-edited file), what named it names the first holder. A cue or
    /// pick naming a set or choice the show hasn't is left as it was.
    pub(super) fn renumber_variants(&mut self) -> std::collections::HashMap<u32, u32> {
        let mut map = std::collections::HashMap::new();
        let mut next: u32 = 1;
        for s in &mut self.variants {
            let active = s.active;
            let mut active_new = None;
            map.entry(s.id).or_insert(next);
            s.id = next;
            next = next.saturating_add(1);
            for c in &mut s.choices {
                let new = next;
                next = next.saturating_add(1);
                if c.id == active && active_new.is_none() {
                    active_new = Some(new);
                }
                map.entry(c.id).or_insert(new);
                c.id = new;
            }
            // (One that was none of its choices stays none: the first plays.)
            s.active = active_new.unwrap_or(0);
        }
        fn remap<T>(map: &std::collections::HashMap<u32, u32>, m: &mut BTreeMap<u32, T>) {
            let old = std::mem::take(m);
            for (k, v) in old {
                if let Some(n) = map.get(&k) {
                    m.insert(*n, v);
                }
            }
        }
        for c in &mut self.cues {
            if let Some(v) = &mut c.variants
                && let Some(set) = map.get(&v.set)
            {
                v.set = *set;
                remap(&map, &mut v.files);
                remap(&map, &mut v.words);
            }
            if let CueKind::Control(k) = &mut c.kind
                && let Some(p) = &mut k.variant
                && let (Some(set), Some(choice)) = (map.get(&p.set), map.get(&p.choice))
            {
                p.set = *set;
                p.choice = *choice;
            }
        }
        self.variant_high = None;
        map
    }

    /// A new set with two choices, at the end; its id.
    pub fn add_variant_set(&mut self) -> u32 {
        let (id, _) = self.next_variant_ids(3);
        let names: Vec<&str> = self.variants.iter().map(|s| s.name.as_str()).collect();
        let name = unique_name(&names, &format!("Set {}", self.variants.len() + 1));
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
        self.variant_set(set)?;
        let (id, renumbered) = self.next_variant_ids(1);
        // (Numbered afresh: the set is found by its new id.)
        let set = renumbered.map_or(Some(set), |m| m.get(&set).copied())?;
        let s = self.variant_set_mut(set)?;
        let names: Vec<&str> = s.choices.iter().map(|c| c.name.as_str()).collect();
        let name = unique_name(&names, &format!("Choice {}", s.choices.len() + 1));
        s.choices.push(VariantChoice {
            id,
            name,
            extra: Default::default(),
        });
        Some(id)
    }

    /// `add_variant_choice`, for the tests: what it gave.
    #[cfg(test)]
    pub fn add_variant_set_choice_for_test(&mut self, set: u32) -> Option<u32> {
        self.add_variant_choice(set)
    }

    /// Set variant control cues naming a set (or one of its choices) that is
    /// gone: they put nothing in use (and say so) rather than another's.
    fn forget_picks(&mut self, gone: impl Fn(&super::VariantPick) -> bool) {
        for c in &mut self.cues {
            if let CueKind::Control(k) = &mut c.kind
                && k.variant.as_ref().is_some_and(&gone)
            {
                k.variant = None;
            }
        }
    }

    /// Take a set out, and with it what every cue gave for its choices (the
    /// cues play their own files again).
    pub fn remove_variant_set(&mut self, set: u32) {
        let before = self.variant_high_water();
        self.variants.retain(|s| s.id != set);
        self.keep_variant_high(before);
        for c in &mut self.cues {
            if c.follows() == Some(set) {
                c.variants = None;
            }
        }
        self.forget_picks(|p| p.set == set);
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
        let before = self.variant_high_water();
        let Some(s) = self.variant_set_mut(set) else {
            return false;
        };
        s.choices.retain(|c| c.id != choice);
        if s.active == choice {
            s.active = s.choices[0].id;
        }
        self.keep_variant_high(before);
        self.forget_picks(|p| p.set == set && p.choice == choice);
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

    /// Repair a loaded show (a hand-edited file): sets and choices with ids
    /// that repeat are given new ones, and names that repeat (two sets, or two
    /// choices of a set, called alike) are made unique ("French (2)"), so a
    /// remote's name always names one. A cue following a set the show doesn't
    /// have keeps what it gave (it plays its own file).
    pub(super) fn sanitize_variants(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let repeats = self
            .variants
            .iter()
            .any(|s| !seen.insert(s.id) || s.choices.iter().any(|c| !seen.insert(c.id)));
        if repeats {
            // In order, from 1: what named a repeated id names the first.
            self.renumber_variants();
        }
        let mut names: Vec<String> = Vec::new();
        for s in &mut self.variants {
            let taken: Vec<&str> = names.iter().map(String::as_str).collect();
            s.name = unique_name(&taken, &s.name);
            names.push(s.name.clone());
            let mut choices: Vec<String> = Vec::new();
            for c in &mut s.choices {
                let taken: Vec<&str> = choices.iter().map(String::as_str).collect();
                c.name = unique_name(&taken, &c.name);
                choices.push(c.name.clone());
            }
        }
    }
}

#[cfg(test)]
#[path = "variants_tests.rs"]
mod variants_tests;
