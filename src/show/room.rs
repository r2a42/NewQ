//! Sound placed in the room (object audio; the show's side). An audio
//! output's channels can each be a speaker with a place in the room (metres,
//! the 3D stage's coordinates: right-handed, Y up, so the plan is x across
//! and z deep, y the height). A bus can be *placed in the room*: each cue
//! sent to it has a place (and a spread), and is panned over the speakers of
//! the bus's output by where they are (`media::audio::pan`); a fade cue moves
//! a cue's place. None of it is written while it isn't used, and a show
//! without it plays exactly as before.

use super::{AudioOutputConfig, Kept, Show};
use serde::{Deserialize, Serialize};

/// The most speakers an audio output has (one per device channel).
pub const MAX_SPEAKERS: usize = 64;

/// One of an audio output's device channels, placed in the room.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    /// The device channel, counting from 0.
    pub channel: u16,
    /// Where it is (metres: x across, y up, z deep).
    #[serde(default)]
    pub at: [f32; 3],
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// A bus placed in the room: how its cues are panned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    #[serde(default, skip_serializing_if = "Panning::is_default")]
    pub panning: Panning,
    /// DBAP's fall in level each time the distance doubles (dB).
    #[serde(default = "six", skip_serializing_if = "is_six")]
    pub rolloff_db: f32,
}

impl Default for Placed {
    fn default() -> Placed {
        Placed {
            panning: Panning::Dbap,
            rolloff_db: six(),
        }
    }
}

/// A bus's `placed`, read leniently: absent or null is None; anything else
/// is placed, as written if this NewQ can read it, else the default way.
pub(super) fn lenient_placed<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Placed>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    if v.is_null() {
        return Ok(None);
    }
    Ok(Some(Placed::deserialize(&v).unwrap_or_else(|e| {
        log::warn!("show: {v} isn't known to this NewQ ({e}); placed in the room the default way");
        Placed::default()
    })))
}

fn six() -> f32 {
    6.0
}

fn is_six(v: &f32) -> bool {
    *v == 6.0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// How a placed bus spreads a cue over its speakers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Panning {
    /// Distance-based: by how far each speaker is from the sound (any layout).
    #[default]
    Dbap,
    /// Vector-based: by the sound's direction from the middle of the speakers.
    Vbap,
    /// One a newer NewQ wrote, kept as it was written (`show::compat`):
    /// distance-based here.
    #[serde(untagged)]
    Other(Kept),
}

impl Panning {
    pub const ALL: [Panning; 2] = [Panning::Dbap, Panning::Vbap];

    pub fn is_default(&self) -> bool {
        *self == Panning::Dbap
    }

    pub fn label(self) -> &'static str {
        match self {
            Panning::Dbap => "By distance (DBAP)",
            Panning::Vbap => "By direction (VBAP)",
            Panning::Other(_) => "A newer NewQ's (by distance here)",
        }
    }
}

/// Where a cue's sound is in the room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    /// Metres: x across, y up, z deep.
    #[serde(default)]
    pub at: [f32; 3],
    /// How wide the sound is (metres): it blurs over more speakers.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub spread: f32,
}

impl Place {
    /// Its four numbers (x, y, z, spread), as a fade moves them.
    pub fn parts(&self) -> [f32; 4] {
        [self.at[0], self.at[1], self.at[2], self.spread]
    }

    pub fn from_parts(p: [f32; 4]) -> Place {
        Place {
            at: [p[0], p[1], p[2]],
            spread: p[3],
        }
    }
}

/// One part of a sound's place (x, y, z or spread) on its way: from `from`
/// to `to` over `dur` seconds along `curve`, `t` seconds in (a still part:
/// `dur` 0, `from` = `to`). What a seek's chase and the heartbeat carry, so
/// each part arrives on its own time and along its own curve.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartMove {
    pub from: f32,
    pub to: f32,
    #[serde(default)]
    pub dur: f64,
    #[serde(default)]
    pub t: f64,
    #[serde(default, deserialize_with = "super::compat::lenient")]
    pub curve: super::Curve,
}

impl PartMove {
    pub fn still(v: f32) -> PartMove {
        PartMove {
            from: v,
            to: v,
            dur: 0.0,
            t: 0.0,
            curve: super::Curve::Linear,
        }
    }

    /// Where it is now.
    pub fn now(&self) -> f32 {
        if self.dur.is_nan() || self.dur <= 0.0 || self.t >= self.dur {
            self.to
        } else {
            self.curve
                .value(self.from, self.to, (self.t / self.dur).max(0.0), false)
        }
    }

    /// Whether it still moves.
    pub fn moving(&self) -> bool {
        self.dur > 0.0 && self.t < self.dur
    }
}

/// Where a fade cue moves a placed cue's sound: what is not given is left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaceTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spread: Option<f32>,
}

impl PlaceTarget {
    pub fn is_empty(&self) -> bool {
        *self == PlaceTarget::default()
    }

    /// Its parts in `Place::parts`'s order.
    pub fn parts(&self) -> [Option<f32>; 4] {
        [self.x, self.y, self.z, self.spread]
    }
}

impl AudioOutputConfig {
    /// Its speakers on device channels `< MAX_SPEAKERS`, each channel once
    /// (the first written wins).
    pub fn placed_speakers(&self) -> Vec<&Speaker> {
        let mut seen = [false; MAX_SPEAKERS];
        self.speakers
            .iter()
            .filter(|s| {
                let c = usize::from(s.channel);
                c < MAX_SPEAKERS && !std::mem::replace(&mut seen[c], true)
            })
            .collect()
    }
}

impl Show {
    /// The speakers a placed bus pans over (its output's), and how; None
    /// when the bus isn't placed or its output has no speakers (then it is
    /// an ordinary bus).
    pub fn room_of(&self, bus: super::BusId) -> Option<(&Placed, Vec<&Speaker>)> {
        let b = self.bus(bus)?;
        let placed = b.placed.as_ref()?;
        let out = b
            .output
            .and_then(|o| self.audio_outputs.iter().find(|x| x.id == o))
            .or_else(|| self.audio_outputs.first())?;
        let speakers = out.placed_speakers();
        (!speakers.is_empty()).then_some((placed, speakers))
    }

    /// Where a cue's sound is in the room, if it plays on a placed bus.
    pub fn place_of(&self, m: &super::MediaCue) -> Option<Place> {
        let bus = m.audio_bus?;
        self.room_of(bus)?;
        Some(m.place.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::{CueKind, CueType};

    fn show() -> Show {
        let mut show = Show::default();
        show.add_audio_output();
        for ty in [CueType::Audio, CueType::Fade] {
            let c = show.make_cue(ty, None, show.cues.len());
            show.cues.push(c);
        }
        show.add_bus();
        show
    }

    #[test]
    fn nothing_new_is_written_until_it_is_used() {
        let show = show();
        let json = serde_json::to_string(&show).unwrap();
        for word in ["speakers", "placed", "\"place\"", "panning", "rolloff"] {
            assert!(!json.contains(word), "{word} written: {json}");
        }
        let back: Show = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }

    #[test]
    fn speakers_a_placed_bus_a_place_and_a_fade_to_a_place_are_read_back() {
        let mut show = show();
        let b = show.audio_buses[0].id;
        show.audio_outputs[0].speakers = vec![
            Speaker {
                channel: 0,
                at: [-2.0, 3.0, 1.0],
                name: "L".into(),
            },
            Speaker {
                channel: 1,
                at: [2.0, 3.0, 1.0],
                name: String::new(),
            },
        ];
        show.audio_buses[0].placed = Some(Placed {
            panning: Panning::Vbap,
            rolloff_db: 4.5,
        });
        let m = show.cues[0].kind.media_mut().unwrap();
        m.audio_bus = Some(b);
        m.place = Some(Place {
            at: [1.0, 1.5, 2.0],
            spread: 0.5,
        });
        if let CueKind::Fade(f) = &mut show.cues[1].kind {
            f.place.x = Some(-1.0);
        }
        let json = serde_json::to_string(&show).unwrap();
        let back: Show = serde_json::from_str(&json).unwrap();
        assert_eq!(back.audio_outputs, show.audio_outputs);
        assert_eq!(back.audio_buses, show.audio_buses);
        assert_eq!(back.cues[0].kind.media(), show.cues[0].kind.media());
        let CueKind::Fade(f) = &back.cues[1].kind else {
            panic!("a fade cue")
        };
        assert_eq!(f.place.parts(), [Some(-1.0), None, None, None]);
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        let (placed, sp) = back.room_of(b).unwrap();
        assert_eq!((placed.panning, sp.len()), (Panning::Vbap, 2));
        assert_eq!(
            back.place_of(back.cues[0].kind.media().unwrap())
                .unwrap()
                .at,
            [1.0, 1.5, 2.0]
        );
        // A bus at its defaults writes only that it is placed.
        let mut plain = show.clone();
        plain.audio_buses[0].placed = Some(Placed::default());
        let json = serde_json::to_string(&plain.audio_buses[0]).unwrap();
        assert!(json.contains("\"placed\":{}"), "{json}");
    }

    #[test]
    fn a_later_newqs_panning_is_kept_and_pans_by_distance() {
        let mut show = show();
        show.audio_buses[0].placed = Some(Placed {
            panning: Panning::Vbap,
            rolloff_db: 6.0,
        });
        let json = serde_json::to_string(&show).unwrap();
        let later = json.replace("\"Vbap\"", "{\"Ambisonic\":{\"order\":3}}");
        assert_ne!(later, json);
        let back: Show = serde_json::from_str(&later).unwrap();
        let p = back.audio_buses[0].placed.as_ref().unwrap().panning;
        assert!(matches!(p, Panning::Other(_)), "{p:?}");
        assert_eq!(serde_json::to_string(&back).unwrap(), later);
    }

    #[test]
    fn a_later_newqs_odd_speaker_and_placed_never_stop_the_show_loading() {
        let mut show = show();
        show.audio_outputs[0].speakers = vec![Speaker {
            channel: 1,
            at: [1.0, 2.0, 3.0],
            name: "R".into(),
        }];
        show.audio_buses[0].placed = Some(Placed::default());
        let mut v = serde_json::to_value(&show).unwrap();
        v["audio_outputs"][0]["speakers"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"channel": "13.1", "at": {"polar": [1, 2]}}));
        v["audio_buses"][0]["placed"] = serde_json::json!({"rolloff_db": "steep", "panning": 7});
        let back: Show = serde_json::from_value(v).expect("the show loads");
        let sp = &back.audio_outputs[0].speakers;
        assert_eq!(sp.len(), 1, "the odd speaker is left out, the other kept");
        assert_eq!(sp[0].name, "R");
        assert_eq!(back.audio_buses[0].placed, Some(Placed::default()));
        // And a bus not placed stays not placed.
        let mut v = serde_json::to_value(&show).unwrap();
        v["audio_buses"][0]["placed"] = serde_json::Value::Null;
        let back: Show = serde_json::from_value(v).unwrap();
        assert_eq!(back.audio_buses[0].placed, None);
    }

    #[test]
    fn a_placed_bus_without_speakers_is_an_ordinary_bus() {
        let mut show = show();
        let b = show.audio_buses[0].id;
        show.audio_buses[0].placed = Some(Placed::default());
        let m = show.cues[0].kind.media_mut().unwrap();
        m.audio_bus = Some(b);
        assert!(show.room_of(b).is_none());
        assert!(show.place_of(show.cues[0].kind.media().unwrap()).is_none());
        // A channel past the most, and a channel twice: left out, the first kept.
        show.audio_outputs[0].speakers = vec![
            Speaker {
                channel: 70,
                at: [0.0; 3],
                name: String::new(),
            },
            Speaker {
                channel: 2,
                at: [1.0, 0.0, 0.0],
                name: String::new(),
            },
            Speaker {
                channel: 2,
                at: [9.0, 0.0, 0.0],
                name: String::new(),
            },
        ];
        let sp = show.audio_outputs[0].placed_speakers();
        assert_eq!(sp.len(), 1);
        assert_eq!(sp[0].at[0], 1.0);
        // Without a place of its own, the cue is at the room's 0, 0, 0.
        assert_eq!(
            show.place_of(show.cues[0].kind.media().unwrap()),
            Some(Place::default())
        );
    }
}
