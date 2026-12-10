//! A cue's properties by part, as the inspector's tabs group them, and the
//! two things done with those parts: **cue templates** (`Show::templates`:
//! each kind's template cue, whose settings new cues of that kind start with)
//! and **Paste properties** (some parts of one cue made in others).
//!
//! `parts_of` is the one table of which parts a kind has: the inspector draws
//! a tab for each, Paste properties offers each, and a part is pasted only
//! onto a cue that has it too (a video's geometry onto a picture, never onto
//! a sound).

use super::*;

/// A part of a cue's settings: a tab of the inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    /// Number, name, armed, colour, notes and what the cue plays or aims at.
    Basics,
    /// Pre-wait, continue, hotkey, MIDI note, timecode, clock, cart.
    Triggers,
    /// Transition, fades, in and out points or how long, loops, speed.
    Time,
    /// Volume, where the sound goes, its channels and matrix.
    Levels,
    /// Display, layer, fit, opacity, position, scale, crop, motion.
    Geometry,
    /// The picture's and the sound's effects, colour and key.
    Effects,
}

impl Part {
    #[cfg(test)]
    pub const ALL: [Part; 6] = [
        Part::Basics,
        Part::Triggers,
        Part::Time,
        Part::Levels,
        Part::Geometry,
        Part::Effects,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Part::Basics => "Basics",
            Part::Triggers => "Triggers",
            Part::Time => "Time & loops",
            Part::Levels => "Levels",
            Part::Geometry => "Geometry",
            Part::Effects => "Effects",
        }
    }
}

/// The parts (the inspector's tabs) a kind of cue has, in order.
pub fn parts_of(ty: CueType) -> &'static [Part] {
    use Part::*;
    match ty {
        CueType::Video | CueType::Camera => &[Basics, Triggers, Time, Levels, Geometry, Effects],
        CueType::Image
        | CueType::Text
        | CueType::Clock
        | CueType::Timer
        | CueType::Shape
        | CueType::Shader => &[Basics, Triggers, Time, Geometry, Effects],
        CueType::Audio | CueType::LiveAudio => &[Basics, Triggers, Time, Levels, Effects],
        CueType::Fade => &[Basics, Triggers, Levels, Geometry, Effects],
        CueType::Stop
        | CueType::Wait
        | CueType::Group
        | CueType::Send
        | CueType::Control
        | CueType::Timecode
        | CueType::Screen
        | CueType::Unknown => &[Basics, Triggers],
    }
}

/// What Paste properties can paste: the tabs but Basics, and of Basics the
/// colour and the notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PropGroup {
    Triggers,
    Time,
    Levels,
    Geometry,
    Effects,
    Colour,
    Notes,
}

impl PropGroup {
    pub const ALL: [PropGroup; 7] = [
        PropGroup::Triggers,
        PropGroup::Time,
        PropGroup::Levels,
        PropGroup::Geometry,
        PropGroup::Effects,
        PropGroup::Colour,
        PropGroup::Notes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PropGroup::Colour => "Colour",
            PropGroup::Notes => "Notes",
            other => other.part().map_or("", Part::label),
        }
    }

    /// What it pastes, said beside its tick.
    pub fn words(self) -> &'static str {
        match self {
            PropGroup::Triggers => {
                "pre-wait, continue, on the cart (never a hotkey, MIDI note or time)"
            }
            PropGroup::Time => "transition, fades, loops, speed; in and out onto the same kind",
            PropGroup::Levels => "volume, audio output, bus, channels, matrix",
            PropGroup::Geometry => "display, layer, fit, opacity, position, scale, crop, motion",
            PropGroup::Effects => "effects, colour and key",
            PropGroup::Colour => "the cue's colour label",
            PropGroup::Notes => "the cue's notes",
        }
    }

    /// The tab it is on (Colour and Notes are on Basics, which isn't pasted whole).
    pub fn part(self) -> Option<Part> {
        match self {
            PropGroup::Triggers => Some(Part::Triggers),
            PropGroup::Time => Some(Part::Time),
            PropGroup::Levels => Some(Part::Levels),
            PropGroup::Geometry => Some(Part::Geometry),
            PropGroup::Effects => Some(Part::Effects),
            PropGroup::Colour | PropGroup::Notes => None,
        }
    }

    /// Whether it makes sense to paste it from a cue of kind `from` onto one
    /// of kind `to`: both have the tab, and both play something (or both are
    /// fades). A cue this NewQ can't read takes only what every cue has.
    pub fn applies(self, from: &CueKind, to: &CueKind) -> bool {
        let Some(part) = self.part() else {
            return true;
        };
        if part == Part::Triggers {
            return true;
        }
        let has = |k: &CueKind| parts_of(k.cue_type()).contains(&part);
        if !has(from) || !has(to) {
            return false;
        }
        match (from, to) {
            (CueKind::Fade(_), CueKind::Fade(_)) => true,
            _ => from.media().is_some() && to.media().is_some(),
        }
    }
}

/// Whether a cue of this kind has a picture (the inspector's Geometry tab).
fn visual(ty: CueType) -> bool {
    parts_of(ty).contains(&Part::Geometry)
}

/// Video, sound and shader cues have a speed.
fn has_speed(ty: CueType) -> bool {
    matches!(ty, CueType::Video | CueType::Audio | CueType::Shader)
}

/// The ids a cue's settings name that a show may not have (a cue copied
/// from another show, a template whose display was removed since).
struct Known {
    outputs: Vec<OutputId>,
    audio_outputs: Vec<AudioOutputId>,
    buses: Vec<BusId>,
}

impl Known {
    fn of(show: &Show) -> Known {
        Known {
            outputs: show.outputs.iter().map(|o| o.id).collect(),
            audio_outputs: show.audio_outputs.iter().map(|o| o.id).collect(),
            buses: show.audio_buses.iter().map(|b| b.id).collect(),
        }
    }

    /// `to`'s routing as `from` has it, where the show has what it names;
    /// else as `to` had it.
    fn display(&self, from: Option<OutputId>, was: Option<OutputId>) -> Option<OutputId> {
        match from {
            Some(o) if !self.outputs.contains(&o) => was,
            other => other,
        }
    }

    fn audio_output(
        &self,
        from: Option<AudioOutputId>,
        was: Option<AudioOutputId>,
    ) -> Option<AudioOutputId> {
        match from {
            Some(o) if !self.audio_outputs.contains(&o) => was,
            other => other,
        }
    }

    fn bus(&self, from: Option<BusId>, was: Option<BusId>) -> Option<BusId> {
        match from {
            Some(b) if !self.buses.contains(&b) => was,
            other => other,
        }
    }
}

/// Make `group` of `from` in `to`, where it applies; whether it did.
fn paste_group(from: &Cue, to: &mut Cue, group: PropGroup, known: &Known) -> bool {
    if !group.applies(&from.kind, &to.kind) {
        return false;
    }
    let (from_ty, to_ty) = (from.kind.cue_type(), to.kind.cue_type());
    match group {
        PropGroup::Colour => to.color = from.color,
        PropGroup::Notes => to.notes = from.notes.clone(),
        // (A hotkey, a MIDI note, a timecode or a time of day fires one cue:
        // pasted to several, they would fire them all.)
        PropGroup::Triggers => {
            to.pre_wait = from.pre_wait;
            to.continue_mode = from.continue_mode;
            to.cart = from.cart;
        }
        PropGroup::Time => {
            let (Some(a), Some(b)) = (from.kind.media(), to.kind.media_mut()) else {
                return false;
            };
            if visual(from_ty) && visual(to_ty) {
                b.transition = a.transition;
            }
            b.fade_in = a.fade_in;
            b.fade_out = a.fade_out;
            b.curve = a.curve;
            b.loop_media = a.loop_media;
            b.loop_count = a.loop_count;
            b.play_on = a.play_on;
            b.run_out = a.run_out;
            b.run_out_fade = a.run_out_fade;
            b.runs_unseen = a.runs_unseen;
            if to_ty == CueType::Video {
                b.hold_last_frame = a.hold_last_frame;
            }
            if has_speed(from_ty) && has_speed(to_ty) {
                b.rate = a.rate.clone();
            }
            // A picture's hold time is a video's out point: only onto the same kind.
            if from_ty == to_ty {
                b.start = a.start;
                b.end = a.end;
            }
        }
        PropGroup::Levels => match (&from.kind, &mut to.kind) {
            (CueKind::Fade(a), CueKind::Fade(b)) => {
                b.volume_db = a.volume_db;
                b.matrix = a.matrix.clone();
                b.place = a.place;
            }
            (a, b) => {
                if let (CueKind::Camera(a), CueKind::Camera(b)) = (a, &mut *b) {
                    b.sound = a.sound;
                    b.sound_channel = a.sound_channel;
                }
                let (Some(a), Some(b)) = (a.media(), b.media_mut()) else {
                    return false;
                };
                b.volume_db = a.volume_db;
                b.audio_output = known.audio_output(a.audio_output, b.audio_output);
                b.audio_bus = known.bus(a.audio_bus, b.audio_bus);
                b.place = a.place;
                b.audio_channel = a.audio_channel;
                b.matrix = a.matrix.clone();
            }
        },
        PropGroup::Geometry => match (&from.kind, &mut to.kind) {
            (CueKind::Fade(a), CueKind::Fade(b)) => {
                b.opacity = a.opacity;
                b.geometry = a.geometry;
            }
            (a, b) => {
                let (Some(a), Some(b)) = (a.media(), b.media_mut()) else {
                    return false;
                };
                b.output = known.display(a.output, b.output);
                b.also_on = a
                    .also_on
                    .iter()
                    .copied()
                    .filter(|o| known.outputs.contains(o) && Some(*o) != b.output)
                    .collect();
                b.layer = a.layer;
                b.fit = a.fit;
                b.opacity = a.opacity;
                b.transform = a.transform;
                b.motion = a.motion.clone();
            }
        },
        PropGroup::Effects => match (&from.kind, &mut to.kind) {
            (CueKind::Fade(a), CueKind::Fade(b)) => b.shader = a.shader.clone(),
            (a, b) => {
                let (Some(a), Some(b)) = (a.media(), b.media_mut()) else {
                    return false;
                };
                // Only the effects the cue can have: the picture's on a
                // picture, the sound's on what has sound.
                let picture = visual(to_ty);
                let sound = matches!(to_ty, CueType::Video | CueType::Audio | CueType::LiveAudio);
                b.effects = a
                    .effects
                    .iter()
                    .filter(|e| if e.kind.is_sound() { sound } else { picture })
                    .cloned()
                    .collect();
                if visual(from_ty) && picture {
                    b.color = a.color;
                }
            }
        },
    }
    true
}

/// Of `groups`, those that apply from `from` to at least one of `to`.
pub fn groups_for(from: &CueKind, to: &[&CueKind]) -> Vec<PropGroup> {
    PropGroup::ALL
        .into_iter()
        .filter(|g| to.iter().any(|t| g.applies(from, t)))
        .collect()
}

impl Show {
    /// Paste `groups` of `from` (a copy of a cue, perhaps from another show)
    /// onto each of `to`, where they make sense. How many cues changed.
    pub fn paste_properties(&mut self, from: &Cue, to: &[CueId], groups: &[PropGroup]) -> usize {
        let known = Known::of(self);
        let mut changed = 0;
        for cue in self.cues.iter_mut().filter(|c| to.contains(&c.id)) {
            let mut any = false;
            for g in groups {
                any |= paste_group(from, cue, *g, &known);
            }
            if any {
                changed += 1;
            }
        }
        changed
    }

    /// The template new cues of kind `ty` start with, if the show has one.
    /// (A template of a kind this NewQ can't read is kept, never used.)
    pub fn template(&self, ty: CueType) -> Option<&Cue> {
        let ty = template_kind(ty);
        self.templates
            .iter()
            .find(|t| t.kind.is_known() && t.kind.cue_type() == ty)
    }

    pub fn template_mut(&mut self, ty: CueType) -> Option<&mut Cue> {
        let ty = template_kind(ty);
        self.templates
            .iter_mut()
            .find(|t| t.kind.is_known() && t.kind.cue_type() == ty)
    }

    /// Make `cue` the template for its kind (Make this cue the template):
    /// what is its own (number, name, file, target, the triggers that fire
    /// it alone) is left out.
    pub fn set_template(&mut self, cue: &Cue) {
        let ty = cue.kind.cue_type();
        if !cue.kind.is_known() {
            return;
        }
        let mut t = cue.clone();
        t.id = CueId(self.alloc_id());
        t.number = String::new();
        t.name = format!("{} template", ty.label());
        t.parent = None;
        t.list = 0;
        t.hotkey = None;
        t.midi_note = None;
        t.timecode = None;
        t.clock = None;
        if let Some(m) = t.kind.media_mut() {
            m.file = PathBuf::new();
            m.sequence = None;
            m.slide_fade = None;
            m.slide_duration = None;
        }
        if let Some(target) = t.kind.target_mut() {
            *target = None;
        }
        // (A slide show made the template would make every new group one.)
        if let CueKind::Group(g) = &mut t.kind {
            g.timeline = None;
            g.slides = None;
        }
        if let CueKind::Shader(s) = &mut t.kind {
            s.params.clear();
        }
        match self.template_mut(ty) {
            Some(old) => *old = t,
            None => self.templates.push(t),
        }
    }

    /// A template for kind `ty` as NewQ makes such a cue, to edit.
    pub fn new_template(&mut self, ty: CueType) {
        let ty = template_kind(ty);
        let cue = self.plain_cue(ty, None, self.cues.len());
        self.set_template(&cue);
    }

    /// Back to NewQ's own settings for kind `ty`.
    pub fn reset_template(&mut self, ty: CueType) {
        let ty = template_kind(ty);
        self.templates
            .retain(|t| !(t.kind.is_known() && t.kind.cue_type() == ty));
    }

    /// Give a cue just made as `made_as` its kind's template's settings,
    /// keeping what is its own: its id, number, name, place in the list, its
    /// file, target, device and words (a clock's and a timer's too), and the
    /// triggers that fire it alone. A display, audio output or bus the show
    /// no longer has is left as the cue had it.
    pub(super) fn apply_template(&self, cue: &mut Cue) {
        let Some(t) = self.template(cue.kind.cue_type()) else {
            return;
        };
        let known = Known::of(self);
        let mut new = t.clone();
        new.id = cue.id;
        new.number = std::mem::take(&mut cue.number);
        new.name = std::mem::take(&mut cue.name);
        new.parent = cue.parent;
        new.list = cue.list;
        new.hotkey = cue.hotkey.take();
        new.midi_note = cue.midi_note;
        new.timecode = cue.timecode;
        new.clock = cue.clock;
        // A control cue still called what its action is follows the template's.
        if let (CueKind::Control(a), CueKind::Control(b)) = (&cue.kind, &new.kind)
            && new.name == a.action.label()
        {
            new.name = b.action.label().to_string();
        }
        if let (Some(old), Some(m)) = (cue.kind.media(), new.kind.media_mut()) {
            m.file = old.file.clone();
            m.sequence = old.sequence;
            m.slide_fade = old.slide_fade;
            m.slide_duration = old.slide_duration;
            m.output = known.display(m.output, old.output);
            m.also_on.retain(|o| known.outputs.contains(o));
            m.audio_output = known.audio_output(m.audio_output, old.audio_output);
            m.audio_bus = known.bus(m.audio_bus, old.audio_bus);
        }
        match (&cue.kind, &mut new.kind) {
            // A clock or a timer stays one, with its own words; a plain text
            // takes the template's.
            (CueKind::Text(old), CueKind::Text(t)) if !old.source.is_static() => {
                t.text = old.text.clone();
                t.source = old.source;
            }
            // A shader's file and numbers are the cue's own.
            (CueKind::Shader(old), CueKind::Shader(t)) => t.params = old.params.clone(),
            (CueKind::Fade(old), CueKind::Fade(t)) => {
                t.bus = known.bus(t.bus, None);
                if t.bus.is_none() {
                    t.target = old.target;
                }
            }
            (CueKind::Stop(old), CueKind::Stop(t)) => t.target = old.target,
            (CueKind::Control(old), CueKind::Control(t)) => t.target = old.target,
            (CueKind::Screen(old), CueKind::Screen(t)) => t.screen = old.screen,
            (CueKind::Group(old), CueKind::Group(t)) => {
                t.timeline = old.timeline.clone();
                t.slides = old.slides;
            }
            _ => {}
        }
        *cue = new;
    }
}

/// The kind whose template a way of making a cue takes: a clock or a timer
/// is a text cue.
pub fn template_kind(ty: CueType) -> CueType {
    match ty {
        CueType::Clock | CueType::Timer => CueType::Text,
        other => other,
    }
}

/// The kinds that have a template, in the order the templates page lists them.
pub const TEMPLATE_KINDS: [CueType; 16] = [
    CueType::Video,
    CueType::Image,
    CueType::Audio,
    CueType::Text,
    CueType::Shape,
    CueType::Shader,
    CueType::Camera,
    CueType::LiveAudio,
    CueType::Fade,
    CueType::Stop,
    CueType::Wait,
    CueType::Group,
    CueType::Control,
    CueType::Send,
    CueType::Timecode,
    CueType::Screen,
];

/// Every field of a cue's playback settings, by the part it is pasted with
/// (none: it is the cue's own, or Basics'). A new field doesn't compile here
/// until it is given one.
#[cfg(test)]
pub(super) fn media_field_parts(m: &MediaCue) -> usize {
    let MediaCue {
        file: _,        // Basics: the cue's own
        sequence: _,    // Basics: goes with the file
        deinterlace: _, // Basics: how the file is read
        slide_fade: _,  // a slide's own (set by its slide show)
        slide_duration: _,
        crossfade: _,  // legacy, read once
        transition: _, // Time
        fade_in: _,
        fade_out: _,
        curve: _,
        start: _,
        end: _,
        loop_media: _,
        loop_count: _,
        hold_last_frame: _,
        play_on: _,
        rate: _,
        run_out: _,
        run_out_fade: _,
        runs_unseen: _,
        volume_db: _, // Levels
        audio_output: _,
        audio_bus: _,
        place: _,
        audio_channel: _,
        matrix: _,
        output: _, // Geometry
        also_on: _,
        layer: _,
        fit: _,
        opacity: _,
        transform: _,
        motion: _,
        effects: _, // Effects
        color: _,
    } = m;
    35
}

#[cfg(test)]
#[path = "props_tests.rs"]
mod tests;
