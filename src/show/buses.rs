//! Audio buses and speaker processing (the show's side): named buses that
//! cues send their sound to, each with its own level, mute and matrix to an
//! audio output's device channels; and the processing an audio output or a
//! bus can put its sound through (EQ, a delay for lining up speakers, a
//! limiter, ducking under another bus). A show without any of it plays
//! exactly as before: nothing is written, nothing is built in the mixer.

use super::{AudioOutputId, Crosspoint, Kept, MediaCue, Show};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub struct BusId(pub u64);

/// The most channels a bus has.
pub const MAX_BUS_CHANNELS: u16 = 64;
/// The most EQ bands a strip has.
pub const MAX_EQ_BANDS: usize = 8;
/// The longest delay for lining up a speaker, in milliseconds (about 170 m of air).
pub const MAX_ALIGN_MS: f32 = 500.0;

/// A named bus between cues and an audio output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioBus {
    pub id: BusId,
    pub name: String,
    /// How many channels it has (1 to `MAX_BUS_CHANNELS`).
    #[serde(default = "two")]
    pub channels: u16,
    /// The audio output it plays on; None = the show's first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<AudioOutputId>,
    /// Its level (dB), which a fade cue can move.
    #[serde(default, skip_serializing_if = "is_zero_db")]
    pub level_db: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mute: bool,
    /// Which of its channels plays on which channel of the output's device,
    /// how loud (`from` is the bus's channel). Empty = its channel n on the
    /// device's channel n.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matrix: Vec<Crosspoint>,
    #[serde(default, skip_serializing_if = "Processing::is_default")]
    pub processing: Processing,
    /// Placed in the room (`show::room`): each of its cues is panned over its
    /// output's speakers by where it is. None: an ordinary bus.
    /// (Read leniently: one a later NewQ wrote that this one can't read is
    /// placed in the room the default way, never a show that fails to load.)
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::room::lenient_placed"
    )]
    pub placed: Option<super::Placed>,
}

fn two() -> u16 {
    2
}

fn is_zero_db(v: &f32) -> bool {
    *v == 0.0
}

fn is_zero_f(v: &f32) -> bool {
    *v == 0.0
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_true(v: &bool) -> bool {
    *v
}

fn yes() -> bool {
    true
}

impl AudioBus {
    /// Its channel count as the mixer takes it (a hand-edited 0 is 1).
    pub fn width(&self) -> usize {
        usize::from(self.channels.clamp(1, MAX_BUS_CHANNELS))
    }

    /// Its crosspoints as gains (bus channel, device channel, gain).
    pub fn points(&self) -> Vec<(usize, usize, f32)> {
        if self.matrix.is_empty() {
            return (0..self.width()).map(|c| (c, c, 1.0)).collect();
        }
        self.matrix
            .iter()
            .filter(|p| usize::from(p.from) < self.width() && p.db.is_finite())
            .map(|p| {
                let g = if p.db > -120.0 {
                    super::db_to_gain(p.db)
                } else {
                    0.0
                };
                (usize::from(p.from), usize::from(p.to), g)
            })
            .collect()
    }
}

/// What an audio output or a bus puts its sound through. All of it off is
/// the default, and then nothing is built (the sound is as it was).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Processing {
    /// Parametric EQ, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eq: Vec<EqBand>,
    /// Held back this long (ms) to line the speakers up. Unlike the Sync
    /// page's sound delay (`AudioOutputConfig::delay_ms`, for lining sound up
    /// with pictures), it delays the sound itself, not when the cue starts.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub delay_ms: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limiter: Option<Limiter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<Duck>,
}

impl Processing {
    pub fn is_default(&self) -> bool {
        *self == Processing::default()
    }

    /// Whether any of it changes the sound (a band switched off, or flat,
    /// changes nothing).
    pub fn is_active(&self) -> bool {
        self.eq.iter().any(EqBand::acts)
            || self.align_ms() > 0.0
            || self.limiter.is_some()
            || self.duck.is_some()
    }

    /// The delay, kept to what the mixer can hold.
    pub fn align_ms(&self) -> f32 {
        if self.delay_ms.is_finite() {
            self.delay_ms.clamp(0.0, MAX_ALIGN_MS)
        } else {
            0.0
        }
    }
}

/// One band of EQ.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub kind: EqKind,
    /// Its frequency (Hz): the middle of a peak, the corner of a shelf or filter.
    #[serde(default = "default_freq")]
    pub freq: f32,
    /// Boost or cut (dB); not used by the filters.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub gain_db: f32,
    /// How narrow a peak is (a filter's and a shelf's slope is fixed).
    #[serde(default = "default_q")]
    pub q: f32,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub on: bool,
}

fn default_q() -> f32 {
    1.0
}

fn default_freq() -> f32 {
    1_000.0
}

impl EqBand {
    pub fn new(kind: EqKind) -> EqBand {
        let freq = match kind {
            EqKind::LowShelf => 120.0,
            EqKind::HighShelf => 8_000.0,
            EqKind::HighPass => 80.0,
            EqKind::LowPass => 16_000.0,
            EqKind::Peak | EqKind::Other(_) => 1_000.0,
        };
        EqBand {
            kind,
            freq,
            gain_db: 0.0,
            q: 1.0,
            on: true,
        }
    }

    /// Whether it changes the sound.
    pub fn acts(&self) -> bool {
        self.on
            && self.freq.is_finite()
            && self.freq > 0.0
            && match self.kind {
                EqKind::HighPass | EqKind::LowPass => true,
                EqKind::Peak | EqKind::LowShelf | EqKind::HighShelf => {
                    self.gain_db.is_finite() && self.gain_db.abs() >= 0.01
                }
                EqKind::Other(_) => false,
            }
    }
}

/// What a band of EQ does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EqKind {
    LowShelf,
    Peak,
    HighShelf,
    /// Cuts below its frequency (12 dB an octave).
    HighPass,
    /// Cuts above its frequency (12 dB an octave).
    LowPass,
    /// One a newer NewQ wrote, kept as it was written (`show::compat`). It
    /// does nothing here (the band is flat).
    #[serde(untagged)]
    Other(Kept),
}

impl EqKind {
    pub const ALL: [EqKind; 5] = [
        EqKind::HighPass,
        EqKind::LowShelf,
        EqKind::Peak,
        EqKind::HighShelf,
        EqKind::LowPass,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EqKind::LowShelf => "Low shelf",
            EqKind::Peak => "Peak",
            EqKind::HighShelf => "High shelf",
            EqKind::HighPass => "High-pass",
            EqKind::LowPass => "Low-pass",
            EqKind::Other(_) => "A newer NewQ's (flat here)",
        }
    }

    /// Whether its gain is used.
    pub fn has_gain(self) -> bool {
        matches!(self, EqKind::LowShelf | EqKind::Peak | EqKind::HighShelf)
    }
}

/// A limiter: the sound never goes over its threshold (it looks a little
/// ahead, so it is held back by about a millisecond and a half while on).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limiter {
    /// The most the sound reaches (dBFS).
    #[serde(default = "default_limit")]
    pub threshold_db: f32,
    /// How long it takes to let go after a peak (ms).
    #[serde(default = "default_limiter_release")]
    pub release_ms: f32,
}

fn default_limiter_release() -> f32 {
    100.0
}

fn default_limit() -> f32 {
    -1.0
}

impl Default for Limiter {
    fn default() -> Limiter {
        Limiter {
            threshold_db: default_limit(),
            release_ms: default_limiter_release(),
        }
    }
}

/// Ducking: the sound is turned down while another bus plays (music under a
/// voice-over).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Duck {
    /// The bus whose sound turns this one down (none read: none, so it ducks
    /// nothing).
    #[serde(default = "no_bus")]
    pub by: BusId,
    /// How far down (dB, a positive number).
    #[serde(default = "default_amount")]
    pub amount_db: f32,
    /// How long going down takes (ms).
    #[serde(default = "default_attack")]
    pub attack_ms: f32,
    /// How long coming back up takes (ms).
    #[serde(default = "default_duck_release")]
    pub release_ms: f32,
    /// How loud the other bus must be to turn this one down (dBFS).
    #[serde(default = "default_duck_threshold")]
    pub threshold_db: f32,
}

fn no_bus() -> BusId {
    BusId(0)
}

fn default_amount() -> f32 {
    12.0
}

fn default_attack() -> f32 {
    50.0
}

fn default_duck_release() -> f32 {
    500.0
}

fn default_duck_threshold() -> f32 {
    -40.0
}

impl Duck {
    pub fn by(by: BusId) -> Duck {
        Duck {
            by,
            amount_db: default_amount(),
            attack_ms: default_attack(),
            release_ms: default_duck_release(),
            threshold_db: default_duck_threshold(),
        }
    }
}

impl Show {
    pub fn bus(&self, id: BusId) -> Option<&AudioBus> {
        self.audio_buses.iter().find(|b| b.id == id)
    }

    #[cfg(test)]
    pub fn bus_mut(&mut self, id: BusId) -> Option<&mut AudioBus> {
        self.audio_buses.iter_mut().find(|b| b.id == id)
    }

    /// A new bus, stereo, on the first audio output, its channels on the
    /// device's first ones.
    pub fn add_bus(&mut self) -> BusId {
        let id = BusId(self.alloc_id());
        let name = format!("Bus {}", self.audio_buses.len() + 1);
        self.audio_buses.push(AudioBus {
            id,
            name,
            channels: 2,
            output: None,
            level_db: 0.0,
            mute: false,
            matrix: (0..2)
                .map(|c| Crosspoint {
                    from: c,
                    to: u16::from(c),
                    db: 0.0,
                })
                .collect(),
            processing: Processing::default(),
            placed: None,
        });
        id
    }

    /// Take a bus away: the cues that sent to it go straight to their audio
    /// output again, and nothing is ducked by it.
    pub fn remove_bus(&mut self, id: BusId) {
        self.audio_buses.retain(|b| b.id != id);
        for b in &mut self.audio_buses {
            if b.processing.duck.is_some_and(|d| d.by == id) {
                b.processing.duck = None;
            }
        }
        for o in &mut self.audio_outputs {
            if o.processing.duck.is_some_and(|d| d.by == id) {
                o.processing.duck = None;
            }
        }
        for c in &mut self.cues {
            if let Some(m) = c.kind.media_mut()
                && m.audio_bus == Some(id)
            {
                m.audio_bus = None;
            }
            // A fade of the bus fades nothing now (not the cue it once named).
            if let super::CueKind::Fade(f) = &mut c.kind
                && f.bus == Some(id)
            {
                f.bus = None;
                f.target = None;
            }
        }
    }

    /// The audio output a cue's sound plays on: its bus's, if it sends to a
    /// bus the show has, else its own (None = the show's first).
    pub fn sound_output(&self, m: &MediaCue) -> Option<AudioOutputId> {
        match m.audio_bus.and_then(|b| self.bus(b)) {
            Some(bus) => bus
                .output
                .filter(|o| self.audio_outputs.iter().any(|x| x.id == *o))
                .or_else(|| self.audio_outputs.first().map(|o| o.id)),
            None => m.audio_output,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::{CueKind, CueType, Curve};

    /// A show with an audio output, an audio cue and a fade cue, as 0.30 wrote it.
    fn old_show() -> Show {
        let mut show = Show::default();
        show.add_audio_output();
        for ty in [CueType::Audio, CueType::Fade] {
            let c = show.make_cue(ty, None, show.cues.len());
            show.cues.push(c);
        }
        show
    }

    #[test]
    fn an_old_show_writes_nothing_new_and_loads_as_it_was() {
        let show = old_show();
        let json = serde_json::to_string(&show).unwrap();
        for word in [
            "audio_buses",
            "audio_bus",
            "processing",
            "\"bus\"",
            "EqualPower",
        ] {
            assert!(!json.contains(word), "{word} written: {json}");
        }
        let back: Show = serde_json::from_str(&json).unwrap();
        assert!(back.audio_buses.is_empty());
        assert!(back.audio_outputs[0].processing.is_default());
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }

    #[test]
    fn buses_processing_and_the_new_curves_are_written_and_read_back() {
        let mut show = old_show();
        let out = show.audio_outputs[0].id;
        let b = show.add_bus();
        let vo = show.add_bus();
        {
            let bus = show.bus_mut(b).unwrap();
            bus.channels = 16;
            bus.output = Some(out);
            bus.level_db = -3.0;
            bus.mute = true;
            bus.processing.duck = Some(Duck::by(vo));
            bus.processing.eq.push(EqBand::new(EqKind::HighPass));
        }
        show.audio_outputs[0].processing = Processing {
            eq: vec![EqBand {
                gain_db: 4.0,
                ..EqBand::new(EqKind::Peak)
            }],
            delay_ms: 7.5,
            limiter: Some(Limiter::default()),
            duck: None,
        };
        if let Some(m) = show.cues[0].kind.media_mut() {
            m.audio_bus = Some(b);
            m.curve = Curve::EqualPower;
        }
        if let CueKind::Fade(f) = &mut show.cues[1].kind {
            f.bus = Some(b);
            f.curve = Curve::Logarithmic;
        }
        let json = serde_json::to_string(&show).unwrap();
        let back: Show = serde_json::from_str(&json).unwrap();
        assert_eq!(back.audio_buses, show.audio_buses);
        assert_eq!(back.audio_outputs, show.audio_outputs);
        assert_eq!(back.cues[0].kind.media(), show.cues[0].kind.media());
        let fade = |s: &Show| match &s.cues[1].kind {
            CueKind::Fade(f) => f.clone(),
            _ => panic!("a fade cue"),
        };
        assert_eq!(fade(&back), fade(&show));
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        // A band's defaults aren't written.
        assert!(!json.contains("\"on\""), "{json}");
    }

    #[test]
    fn a_later_newqs_curve_and_band_are_kept_and_act_as_said() {
        let mut show = old_show();
        let b = show.add_bus();
        show.bus_mut(b)
            .unwrap()
            .processing
            .eq
            .push(EqBand::new(EqKind::Peak));
        let json = serde_json::to_string(&show).unwrap();
        let later = json
            .replace("\"curve\":\"SCurve\"", "\"curve\":\"Bezier\"")
            .replace("\"kind\":\"Peak\"", "\"kind\":\"Tilt\"");
        assert!(later.contains("Bezier") && later.contains("Tilt"));
        let back: Show = serde_json::from_str(&later).unwrap();
        let m = back.cues[0].kind.media().unwrap();
        assert!(matches!(m.curve, Curve::Other(_)), "{:?}", m.curve);
        assert_eq!(m.curve.apply(0.25), Curve::SCurve.apply(0.25));
        let band = back.audio_buses[0].processing.eq[0];
        assert!(matches!(band.kind, EqKind::Other(_)));
        assert!(!band.acts(), "a band this NewQ doesn't know is flat");
        assert_eq!(serde_json::to_string(&back).unwrap(), later);
    }

    #[test]
    fn a_cue_plays_on_its_buses_output_and_a_removed_bus_lets_go_of_it() {
        let mut show = old_show();
        let second = show.add_audio_output();
        let b = show.add_bus();
        let first = show.audio_outputs[0].id;
        if let Some(m) = show.cues[0].kind.media_mut() {
            m.audio_bus = Some(b);
            m.audio_output = Some(second);
        }
        let m = show.cues[0].kind.media().unwrap().clone();
        // The bus plays on the first output (it chose none).
        assert_eq!(show.sound_output(&m), Some(first));
        show.bus_mut(b).unwrap().output = Some(second);
        assert_eq!(show.sound_output(&m), Some(second));
        let vo = show.add_bus();
        show.bus_mut(b).unwrap().processing.duck = Some(Duck::by(vo));
        show.remove_bus(vo);
        assert_eq!(show.bus(b).unwrap().processing.duck, None);
        show.remove_audio_output(second);
        assert_eq!(show.bus(b).unwrap().output, None);
        if let CueKind::Fade(f) = &mut show.cues[1].kind {
            assert!(f.target.is_some());
            f.bus = Some(b);
        }
        show.remove_bus(b);
        let m = show.cues[0].kind.media().unwrap();
        assert_eq!(m.audio_bus, None);
        // Its fade cue fades nothing, not the cue it named before.
        let CueKind::Fade(f) = &show.cues[1].kind else {
            panic!("a fade cue")
        };
        assert_eq!((f.bus, f.target), (None, None));
    }

    #[test]
    fn processing_with_numbers_left_out_reads_with_their_defaults() {
        let p: Processing = serde_json::from_value(serde_json::json!({
            "eq": [{"kind": "Peak", "gain_db": 3.0}],
            "limiter": {},
            "duck": {"attack_ms": 20.0}
        }))
        .unwrap();
        assert_eq!(p.eq[0].freq, 1_000.0);
        assert_eq!(p.limiter, Some(Limiter::default()));
        let d = p.duck.unwrap();
        assert_eq!((d.by, d.amount_db), (BusId(0), 12.0));
    }

    #[test]
    fn a_bus_whose_output_is_gone_plays_on_the_first() {
        let mut show = old_show();
        let first = show.audio_outputs[0].id;
        let b = show.add_bus();
        show.bus_mut(b).unwrap().output = Some(crate::show::AudioOutputId(4242));
        if let Some(m) = show.cues[0].kind.media_mut() {
            m.audio_bus = Some(b);
        }
        let m = show.cues[0].kind.media().unwrap().clone();
        assert_eq!(show.sound_output(&m), Some(first));
    }

    #[test]
    fn a_bus_with_no_matrix_plays_its_channels_on_the_devices_first_ones() {
        let mut show = Show::default();
        let b = show.add_bus();
        let bus = show.bus_mut(b).unwrap();
        bus.matrix.clear();
        bus.channels = 3;
        assert_eq!(bus.points(), vec![(0, 0, 1.0), (1, 1, 1.0), (2, 2, 1.0)]);
        bus.channels = 0;
        assert_eq!(bus.width(), 1, "a hand-edited 0 is one channel");
    }
}
