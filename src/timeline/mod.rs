//! Timelines: a "start all together" group (not a slide show) or a cue list
//! marked as one, whose clips start at their pre-waits on one clock. This is
//! the data that goes in the show file; `model` reads a timeline out of a show,
//! `edit` and `snap` change one, `chase` works out what plays at a given time.
//! The engine's side is `engine/timeline.rs` and the editor is `ui/timeline.rs`.
//!
//! Everything here is `#[serde(default)]` and left out of the file at its
//! default, so a show that uses no timeline is written as before.

pub mod chase;
pub mod edit;
pub mod follow;
pub mod model;
pub mod snap;

use crate::show::{AudioOutputId, CueColor, CueId, OutputId};
use crate::timecode::{Rate, Timecode};
use serde::{Deserialize, Serialize};

/// Which timeline: a timeline group (its clips are its children) or a cue list
/// that is a timeline (its clips are its top-level cues). A kind a later NewQ
/// writes (in a show or a network message) reads as `TimelineKey::UNKNOWN`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum TimelineKey {
    Group(CueId),
    List(u32),
}

impl TimelineKey {
    /// A timeline named in a way this NewQ doesn't know (a later one's): a
    /// list no show has, so it finds nothing, rather than a show that can't
    /// be opened or a network message that closes the connection.
    pub const UNKNOWN: TimelineKey = TimelineKey::List(u32::MAX);
}

impl<'de> Deserialize<'de> for TimelineKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Lenient;
        impl<'de> serde::de::Visitor<'de> for Lenient {
            type Value = TimelineKey;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a timeline")
            }
            // (A later kind with no data is written as its name alone.)
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<TimelineKey, E> {
                Ok(TimelineKey::UNKNOWN)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<TimelineKey, A::Error> {
                let Some(kind) = map.next_key::<String>()? else {
                    return Ok(TimelineKey::UNKNOWN);
                };
                let key = match kind.as_str() {
                    "Group" => TimelineKey::Group(map.next_value()?),
                    "List" => TimelineKey::List(map.next_value()?),
                    _ => {
                        map.next_value::<serde::de::IgnoredAny>()?;
                        TimelineKey::UNKNOWN
                    }
                };
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(key)
            }
        }
        d.deserialize_any(Lenient)
    }
}

/// A place on a timeline: a time, a marker, or the start of a clip.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum TimelinePoint {
    Time(f64),
    Marker(u64),
    Cue(CueId),
}

/// What a timeline pause cue does to the content while the clock is stopped.
/// A kind a later NewQ writes (in a show or a network message) reads as
/// `Nothing`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum PauseFreeze {
    /// The clips playing go on playing (or looping): only the clock stops.
    #[default]
    Nothing,
    /// Every clip of the timeline holds its frame and its sound stops.
    Everything,
    /// Only the clips the cue names (`ControlCue::clips`) hold.
    Clips,
}

impl<'de> Deserialize<'de> for PauseFreeze {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "Everything" => PauseFreeze::Everything,
            "Clips" => PauseFreeze::Clips,
            _ => PauseFreeze::Nothing,
        })
    }
}

impl PauseFreeze {
    pub fn is_nothing(&self) -> bool {
        *self == PauseFreeze::Nothing
    }
}

/// What a clip whose end is kept by the timeline's clock does when its content
/// runs out before the timeline moves on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunOut {
    /// Ends, fading out over `MediaCue::run_out_fade` (picture and sound alike).
    #[default]
    End,
    /// Goes round again from its in point until the timeline ends it.
    Loop,
    /// Holds its last frame (a sound: silence).
    Hold,
}

impl RunOut {
    pub fn is_end(&self) -> bool {
        *self == RunOut::End
    }
}

/// A row of a timeline. Worked out from the clip (see `model::track_of`),
/// never kept on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackId {
    /// Pictures on one display and layer.
    Picture {
        output: Option<OutputId>,
        layer: i32,
    },
    /// Sounds on one audio output.
    Sound { output: Option<AudioOutputId> },
    /// Fade, stop, wait, send, control and timecode cues.
    Cues,
}

/// A named place on a timeline, to jump to. It never holds the clock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: u64,
    pub time: f64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<CueColor>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// A timeline's own settings: on a timeline group (`GroupCue::timeline`) or a
/// timeline list (`CueList::timeline`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineSettings {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// Tracks kept though they have no clips, and the order of tracks. (One
    /// of a kind a newer NewQ wrote is left out: the tracks are worked out
    /// from the clips, so only its place in the order is lost.)
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "crate::show::compat::lenient_vec"
    )]
    pub tracks: Vec<TrackId>,
    /// Clips that overlap on a track crossfade over the overlap.
    #[serde(default, skip_serializing_if = "is_false")]
    pub crossfade_overlaps: bool,
    /// A clip that is invisible (or silent) when the playhead reaches it waits
    /// for its fade-in before its content starts (see `model::lead_in`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub start_on_fade_in: bool,
    /// The clock follows incoming timecode (MIDI Time Code or LTC, as the
    /// show's settings choose), plus an offset (`follow`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timecode: Option<FollowTimecode>,
}

/// A timeline that follows timecode: its clock is the code plus `offset`
/// seconds (negative: code 01:00:00:00 at the timeline's 0 is -3600). When the
/// code stops, the clock runs on by itself for `freewheel` seconds, then does
/// what `then` says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FollowTimecode {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f64,
    #[serde(
        default = "default_freewheel",
        skip_serializing_if = "is_default_freewheel"
    )]
    pub freewheel: f64,
    #[serde(default, skip_serializing_if = "CodeStops::is_stop")]
    pub then: CodeStops,
}

impl Default for FollowTimecode {
    fn default() -> FollowTimecode {
        FollowTimecode {
            offset: 0.0,
            freewheel: FREEWHEEL,
            then: CodeStops::Stop,
        }
    }
}

impl FollowTimecode {
    /// Where the timeline's clock is when the code says `tc` (at `rate`,
    /// counted with `drop`): the frames from the code at its start (`offset`
    /// read as that code's label, hours:minutes:seconds and a part of a
    /// second) to `tc`, counted as that clock counts them, times a frame's
    /// real length. So its 0 is exactly at its start's label at every rate
    /// (at 29.97 non-drop a label's seconds are 0.1% short of real ones:
    /// 01:00:00:00 is 3603.6 s from midnight, and a start counted in clock
    /// seconds would be 3.6 s in). An offset that is no label (positive, or a
    /// day or more back) is added to the code's own seconds.
    pub fn clock_at(&self, tc: Timecode, rate: Rate, drop: bool) -> f64 {
        let drop = rate.drops(drop);
        let start = if self.offset.is_finite() {
            -self.offset
        } else {
            0.0
        };
        match start_count(start, rate, drop) {
            Some(n) => (tc.count(rate, drop) as f64 - n) * rate.frame_seconds(),
            None => tc.seconds(rate, drop) - start,
        }
    }
}

/// The frames (as `Timecode::count` counts them, with a part of one) from
/// midnight to the label `start` seconds of clock time names, at `rate`. A
/// label a drop-frame clock never shows (the start of most minutes) is the
/// first it does. None for no label (before midnight, or a day or more).
fn start_count(start: f64, rate: Rate, drop: bool) -> Option<f64> {
    if !(0.0..86_400.0).contains(&start) {
        return None;
    }
    let whole = start.floor();
    let secs = whole as u64;
    let fps = f64::from(rate.nominal());
    let part = (start - whole) * fps;
    let frames = part.floor().min(fps - 1.0);
    let mut label = Timecode::new(
        (secs / 3600) as u8,
        (secs / 60 % 60) as u8,
        (secs % 60) as u8,
        frames as u8,
    );
    let mut rest = part - frames;
    if !label.possible(rate, drop) {
        label.frames = 2;
        rest = 0.0;
    }
    Some(label.count(rate, drop) as f64 + rest)
}

/// How long a timeline runs on by itself once its timecode stops, unless set.
pub const FREEWHEEL: f64 = 2.0;

fn default_freewheel() -> f64 {
    FREEWHEEL
}

fn is_default_freewheel(v: &f64) -> bool {
    *v == FREEWHEEL
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// What a timeline that follows timecode does once the code has stopped for
/// longer than its freewheel. A kind a later NewQ writes reads as `Stop`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum CodeStops {
    /// It pauses where it is, the picture held (as a pause cue that freezes
    /// everything); the code coming back runs it on from where the code is.
    #[default]
    Stop,
    /// It carries on by itself, as if it had been started by GO.
    CarryOn,
}

impl<'de> Deserialize<'de> for CodeStops {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Any value at all: a later NewQ's choice may carry settings.
        Ok(match serde_json::Value::deserialize(d)? {
            serde_json::Value::String(s) if s == "CarryOn" => CodeStops::CarryOn,
            _ => CodeStops::Stop,
        })
    }
}

impl CodeStops {
    pub const ALL: [CodeStops; 2] = [CodeStops::Stop, CodeStops::CarryOn];

    pub fn is_stop(&self) -> bool {
        *self == CodeStops::Stop
    }

    pub fn label(self) -> &'static str {
        match self {
            CodeStops::Stop => "Pause",
            CodeStops::CarryOn => "Carry on",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            CodeStops::Stop => {
                "It pauses where it is, the picture held; the code coming back runs it on from \
                 where the code is"
            }
            CodeStops::CarryOn => {
                "It carries on by itself, as if started by GO; the code coming back takes it \
                 again"
            }
        }
    }
}

impl TimelineSettings {
    pub fn is_default(&self) -> bool {
        *self == TimelineSettings::default()
    }

    /// What a timeline made in the editor starts with: both rules on. (An old
    /// group has no settings, so it plays as it always did.)
    pub fn for_editor() -> TimelineSettings {
        TimelineSettings {
            crossfade_overlaps: true,
            start_on_fade_in: true,
            ..TimelineSettings::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_at_their_defaults_are_written_as_nothing_and_the_editors_have_both_flags() {
        let d = TimelineSettings::default();
        assert!(d.is_default());
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        let e = TimelineSettings::for_editor();
        assert!(!e.is_default());
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(
            json,
            r#"{"crossfade_overlaps":true,"start_on_fade_in":true}"#
        );
        let back: TimelineSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
        let empty: TimelineSettings = serde_json::from_str("{}").unwrap();
        assert!(empty.is_default());
    }

    #[test]
    fn following_timecode_is_left_out_of_files_unless_set_and_reads_leniently() {
        // Old files (no "timecode") follow nothing.
        let old: TimelineSettings = serde_json::from_str(r#"{"crossfade_overlaps":true}"#).unwrap();
        assert_eq!(old.timecode, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("timecode"));
        // Set at its defaults, only that it follows is written.
        let on = TimelineSettings {
            timecode: Some(FollowTimecode::default()),
            ..TimelineSettings::default()
        };
        let json = serde_json::to_string(&on).unwrap();
        assert_eq!(json, r#"{"timecode":{}}"#);
        assert_eq!(serde_json::from_str::<TimelineSettings>(&json).unwrap(), on);
        let f: FollowTimecode = serde_json::from_str("{}").unwrap();
        assert_eq!((f.freewheel, f.then), (FREEWHEEL, CodeStops::Stop));
        // Set otherwise, it round-trips.
        let set = FollowTimecode {
            offset: -3600.0,
            freewheel: 5.0,
            then: CodeStops::CarryOn,
        };
        let j = serde_json::to_string(&set).unwrap();
        assert_eq!(serde_json::from_str::<FollowTimecode>(&j).unwrap(), set);
        // A later NewQ's choice reads as pausing, whatever shape it has.
        for then in [r#""Chase""#, r#"{"Chase":{"for":3}}"#, "7", "null"] {
            let later: FollowTimecode =
                serde_json::from_str(&format!(r#"{{"then":{then}}}"#)).unwrap();
            assert_eq!(later.then, CodeStops::Stop, "{then}");
        }
    }

    #[test]
    fn the_timelines_0_is_at_its_start_label_at_every_rate() {
        let rates = [
            (Rate::Fps24, false),
            (Rate::Fps25, false),
            (Rate::Fps2997, true),
            (Rate::Fps2997, false),
            (Rate::Fps30, false),
        ];
        for (rate, drop) in rates {
            for h in [1u8, 10] {
                let start = Timecode::new(h, 0, 0, 0);
                let f = FollowTimecode {
                    offset: -f64::from(h) * 3600.0,
                    ..FollowTimecode::default()
                };
                let what = format!("{} at {start}", rate.label_drop(drop));
                assert!(f.clock_at(start, rate, drop).abs() < 1e-9, "{what}");
                // A minute later on the clock: 60 s of its frames (drop frame
                // leaves out two numbers, not two frames).
                let later = start.later(u64::from(rate.nominal()) * 60, rate, false);
                let later = if rate.drops(drop) {
                    start.later(1798, rate, true)
                } else {
                    later
                };
                let want = if rate.drops(drop) {
                    1798.0 * rate.frame_seconds()
                } else {
                    f64::from(rate.nominal()) * 60.0 * rate.frame_seconds()
                };
                let got = f.clock_at(later, rate, drop);
                assert!((got - want).abs() < 1e-9, "{what}: {got} for {want}");
                // A frame before it: one frame before the timeline's 0.
                let before = Timecode::from_count(start.count(rate, drop) - 1, rate, drop);
                let got = f.clock_at(before, rate, drop);
                assert!((got + rate.frame_seconds()).abs() < 1e-9, "{what}: {got}");
            }
        }
        // A start part way into a second: frames at the code's rate (12 at
        // 25 fps is 0.48 s), and the label a drop-frame clock leaves out is
        // its next.
        let f = FollowTimecode {
            offset: -3600.48,
            ..FollowTimecode::default()
        };
        let got = f.clock_at(Timecode::new(1, 0, 0, 12), Rate::Fps25, false);
        assert!(got.abs() < 1e-6, "{got}");
        let f = FollowTimecode {
            offset: -60.0,
            ..FollowTimecode::default()
        };
        let got = f.clock_at(Timecode::new(0, 1, 0, 2), Rate::Fps2997, true);
        assert!(got.abs() < 1e-9, "{got}");
        // No offset: the code's own seconds, as before.
        let f = FollowTimecode::default();
        let t = Timecode::new(2, 3, 4, 5);
        assert_eq!(
            f.clock_at(t, Rate::Fps2997, false),
            t.seconds(Rate::Fps2997, false)
        );
        // An offset that is no label is added to them.
        let f = FollowTimecode {
            offset: 5.0,
            ..FollowTimecode::default()
        };
        assert_eq!(
            f.clock_at(t, Rate::Fps25, false),
            t.seconds(Rate::Fps25, false) + 5.0
        );
    }

    /// A whole show, a timeline group and a timeline list each following
    /// timecode, through its file and back.
    #[test]
    fn a_show_with_timelines_following_timecode_round_trips() {
        use crate::show::{CueKind, CueList, CueType, Show};
        let mut show = Show::default();
        let mut g = show.make_cue(CueType::Group, None, 0);
        let follow = FollowTimecode {
            offset: -36_000.48,
            freewheel: 4.5,
            then: CodeStops::CarryOn,
        };
        if let CueKind::Group(gc) = &mut g.kind {
            gc.timeline = Some(TimelineSettings {
                timecode: Some(follow.clone()),
                ..TimelineSettings::for_editor()
            });
        }
        let gid = g.id;
        show.cues.push(g);
        show.lists.push(CueList {
            id: 1,
            name: "Timeline 1".into(),
            timeline: Some(TimelineSettings {
                timecode: Some(FollowTimecode::default()),
                ..TimelineSettings::default()
            }),
        });
        let json = serde_json::to_string(&show).unwrap();
        let back: Show = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        let CueKind::Group(gc) = &back.cue(gid).unwrap().kind else {
            panic!("not a group");
        };
        assert_eq!(gc.timeline.as_ref().unwrap().timecode, Some(follow));
        assert_eq!(
            back.lists[0].timeline.as_ref().unwrap().timecode,
            Some(FollowTimecode::default())
        );
    }

    #[test]
    fn keys_points_tracks_and_markers_round_trip() {
        let s = TimelineSettings {
            markers: vec![
                Marker {
                    id: 1,
                    time: 12.5,
                    name: "Chorus".into(),
                    color: Some(CueColor::Blue),
                },
                Marker {
                    id: 2,
                    time: 30.0,
                    name: "End".into(),
                    color: None,
                },
            ],
            tracks: vec![
                TrackId::Picture {
                    output: Some(OutputId(3)),
                    layer: -1,
                },
                TrackId::Sound { output: None },
                TrackId::Cues,
            ],
            ..TimelineSettings::for_editor()
        };
        let json = serde_json::to_string(&s).unwrap();
        // A marker without a colour doesn't say so.
        assert_eq!(json.matches("color").count(), 1, "{json}");
        assert_eq!(serde_json::from_str::<TimelineSettings>(&json).unwrap(), s);
        for k in [TimelineKey::Group(CueId(7)), TimelineKey::List(2)] {
            let j = serde_json::to_string(&k).unwrap();
            assert_eq!(serde_json::from_str::<TimelineKey>(&j).unwrap(), k);
        }
        for p in [
            TimelinePoint::Time(1.25),
            TimelinePoint::Marker(4),
            TimelinePoint::Cue(CueId(9)),
        ] {
            let j = serde_json::to_string(&p).unwrap();
            assert_eq!(serde_json::from_str::<TimelinePoint>(&j).unwrap(), p);
        }
        for f in [
            PauseFreeze::Nothing,
            PauseFreeze::Everything,
            PauseFreeze::Clips,
        ] {
            let j = serde_json::to_string(&f).unwrap();
            assert_eq!(serde_json::from_str::<PauseFreeze>(&j).unwrap(), f);
        }
        for r in [RunOut::End, RunOut::Loop, RunOut::Hold] {
            let j = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<RunOut>(&j).unwrap(), r);
        }
        assert!(RunOut::default().is_end() && PauseFreeze::default().is_nothing());
    }
}
