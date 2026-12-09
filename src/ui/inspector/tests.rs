//! The inspector in tabs: no control lost, the chosen tab remembered.

use super::*;
use crate::engine::Engine;
use crate::show::{
    Animated, ColorAdjust, ControlAction, Effect, EffectKind, GroupMode, MotionTrack, SlideShow,
};
use egui::{Pos2, RawInput, Rect, vec2};
use std::collections::{BTreeMap, BTreeSet};

/// A cue of each kind, with what makes the inspector draw its rarer rows
/// switched on (open sections, a placed bus, a timeline clip, a slide…), and
/// the show around it. Named for the baseline file.
pub(super) fn fixtures() -> Vec<(&'static str, Show, CueId)> {
    let mut out = Vec::new();
    let base = || {
        let mut show = Show::default();
        show.add_display();
        show.add_display();
        show.add_audio_output();
        show.audio_outputs[0].speakers = vec![
            crate::show::Speaker {
                channel: 0,
                at: [-3.0, 2.0, 0.0],
                name: String::new(),
            },
            crate::show::Speaker {
                channel: 1,
                at: [3.0, 2.0, 0.0],
                name: String::new(),
            },
        ];
        let placed = show.add_bus();
        show.bus_mut(placed).unwrap().placed = Some(crate::show::Placed::default());
        let plain = show.add_bus();
        (show, placed, plain)
    };
    // Everything a media cue's sections can show.
    let busy = |m: &mut MediaCue| {
        m.transform.x = 0.1;
        m.color = ColorAdjust {
            brightness: 0.2,
            ..ColorAdjust::default()
        };
        *m.motion.track_mut(MotionTrack::X) = Some(Animated::new(0.0));
        m.effects.push(Effect::new(EffectKind::VIDEO[0]));
        m.effects.push(Effect::new(EffectKind::AUDIO[0]));
        m.loop_media = true;
        m.loop_count = 0;
    };
    let push = |show: &mut Show, ty: CueType, f: &mut dyn FnMut(&mut Cue)| -> CueId {
        let mut c = show.make_cue(ty, None, show.cues.len());
        f(&mut c);
        let id = c.id;
        show.cues.push(c);
        id
    };
    for (name, ty, room) in [
        ("video", CueType::Video, false),
        ("video in the room", CueType::Video, true),
        ("image", CueType::Image, false),
        ("audio", CueType::Audio, false),
        ("audio in the room", CueType::Audio, true),
        ("text", CueType::Text, false),
        ("clock", CueType::Clock, false),
        ("shape", CueType::Shape, false),
        ("shader", CueType::Shader, false),
        ("live audio", CueType::LiveAudio, false),
    ] {
        let (mut show, placed, plain) = base();
        let id = push(&mut show, ty, &mut |c| {
            let m = c.kind.media_mut().unwrap();
            busy(m);
            if room {
                m.audio_bus = Some(placed);
            } else {
                m.audio_bus = Some(plain);
                m.matrix = vec![crate::show::Crosspoint {
                    from: 0,
                    to: 0,
                    db: 0.0,
                }];
            }
        });
        out.push((name, show, id));
    }
    for (name, device) in [
        ("camera, sound from an input", "/dev/video0"),
        ("camera, sound with the picture", crate::show::TEST_PATTERN_DEVICE),
        ("camera, no sound to take", ""),
    ] {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Camera, &mut |c| {
            if let CueKind::Camera(cam) = &mut c.kind {
                cam.device = device.to_string();
                cam.sound = true;
                busy(&mut cam.media);
            }
        });
        out.push((name, show, id));
    }
    // Fades: of a sound in the room, of a shader, of a bus.
    {
        let (mut show, placed, _) = base();
        let sound = push(&mut show, CueType::Audio, &mut |c| {
            c.kind.media_mut().unwrap().audio_bus = Some(placed);
        });
        let id = push(&mut show, CueType::Fade, &mut |c| {
            if let CueKind::Fade(f) = &mut c.kind {
                f.target = Some(sound);
                f.matrix.push(crate::show::Crosspoint {
                    from: 0,
                    to: 0,
                    db: 0.0,
                });
            }
        });
        out.push(("fade", show, id));
    }
    {
        let (mut show, _, _) = base();
        let shader = push(&mut show, CueType::Shader, &mut |_| {});
        let id = push(&mut show, CueType::Fade, &mut |c| {
            if let CueKind::Fade(f) = &mut c.kind {
                f.target = Some(shader);
            }
        });
        out.push(("fade of a shader", show, id));
    }
    {
        let (mut show, _, plain) = base();
        let id = push(&mut show, CueType::Fade, &mut |c| {
            if let CueKind::Fade(f) = &mut c.kind {
                f.bus = Some(plain);
                f.target = None;
            }
        });
        out.push(("fade of a bus", show, id));
    }
    for (name, ty) in [
        ("stop", CueType::Stop),
        ("wait", CueType::Wait),
        ("send", CueType::Send),
        ("timecode", CueType::Timecode),
        ("screen", CueType::Screen),
        ("control", CueType::Control),
    ] {
        let (mut show, _, _) = base();
        let id = push(&mut show, ty, &mut |_| {});
        out.push((name, show, id));
    }
    {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Control, &mut |c| {
            if let CueKind::Control(k) = &mut c.kind {
                k.action = ControlAction::TIMELINE[0];
            }
        });
        out.push(("control of a timeline", show, id));
    }
    // Groups: a playlist, a timeline with a clip in it, a slide show with a slide.
    {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Group, &mut |c| {
            if let CueKind::Group(g) = &mut c.kind {
                g.mode = GroupMode::Playlist;
            }
        });
        out.push(("group", show, id));
    }
    {
        let (mut show, _, _) = base();
        let group = push(&mut show, CueType::Group, &mut |c| {
            if let CueKind::Group(g) = &mut c.kind {
                g.mode = GroupMode::Timeline;
            }
        });
        let clip = push(&mut show, CueType::Video, &mut |c| c.parent = Some(group));
        out.push(("timeline group", show.clone(), group));
        out.push(("clip", show, clip));
    }
    {
        let (mut show, _, _) = base();
        let group = push(&mut show, CueType::Group, &mut |c| {
            if let CueKind::Group(g) = &mut c.kind {
                g.slides = Some(SlideShow::default());
            }
        });
        let slide = push(&mut show, CueType::Image, &mut |c| c.parent = Some(group));
        out.push(("slide show", show.clone(), group));
        out.push(("slide", show, slide));
    }
    {
        let (mut show, _, _) = base();
        let id = push(&mut show, CueType::Wait, &mut |c| {
            c.kind = CueKind::Unknown(serde_json::json!({"Hologram": {"depth": 3}}));
        });
        out.push(("unknown", show, id));
    }
    out
}

/// Every piece of text drawn in a frame's shapes.
pub(super) fn texts(shapes: &[egui::epaint::ClippedShape]) -> BTreeSet<String> {
    fn walk(s: &egui::Shape, out: &mut BTreeSet<String>) {
        match s {
            egui::Shape::Text(t) => {
                let text = t.galley.text().trim();
                if !text.is_empty() {
                    out.insert(text.to_string());
                }
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for c in shapes {
        walk(&c.shape, &mut out);
    }
    out
}

/// A label as compared: without the "•" a section's title has when it is set
/// and the count in brackets ("Effects (2) •" is "Effects").
pub(super) fn normal(label: &str) -> String {
    let s = label.trim_end_matches('•').trim_end();
    let s = match (s.rfind(" ("), s.ends_with(')')) {
        (Some(i), true) if s[i + 2..s.len() - 1].chars().all(|c| c.is_ascii_digit()) => &s[..i],
        _ => s,
    };
    s.to_string()
}

/// The texts a frame of `draw` shows, on a window tall enough for everything.
pub(super) fn frame_texts(
    ctx: &egui::Context,
    t: &mut f64,
    draw: &mut dyn FnMut(&mut Ui),
) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    // A few frames: egui lays some things out on the second.
    for _ in 0..3 {
        *t += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 9000.0))),
            time: Some(*t),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| draw(ui));
        out.textures_delta.clear();
        all = texts(&out.shapes);
    }
    all.into_iter().map(|s| normal(&s)).collect()
}

/// The baseline: each fixture's texts as the inspector drew them before it
/// was split into tabs (one long form), "fixture<TAB>text" a line.
const BEFORE: &str = include_str!("before_tabs.txt");

fn baseline() -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in BEFORE.lines() {
        let line = line.trim_end_matches('\r');
        if let Some((k, v)) = line.split_once('\t') {
            out.entry(k.to_string()).or_default().insert(v.to_string());
        }
    }
    out
}

/// What the whole inspector shows of a fixture, tab after tab.
fn all_tabs(show: &mut Show, id: CueId) -> BTreeSet<String> {
    let ctx = egui::Context::default();
    let mut e = Engine::for_tests();
    let mut st = UiState::default();
    st.selected = Some(id);
    let mut t = 1.0;
    let mut all = BTreeSet::new();
    let draw_one = |show: &mut Show, e: &mut Engine, st: &mut UiState, ui: &mut Ui| {
        let mut actions = Vec::new();
        inspector(ui, show, e, st, &mut actions);
    };
    all.extend(frame_texts(&ctx, &mut t, &mut |ui| {
        draw_one(show, &mut e, &mut st, ui)
    }));
    all
}

/// Writes the baseline (run once, before the inspector was split, with
/// `NEWQ_WRITE_INSPECTOR_BASELINE=1`).
#[test]
fn write_the_baseline_when_asked() {
    let Ok(path) = std::env::var("NEWQ_WRITE_INSPECTOR_BASELINE") else {
        return;
    };
    let mut lines = String::new();
    for (name, mut show, id) in fixtures() {
        for text in all_tabs(&mut show, id) {
            // One line each: a text that has lines of its own is left out
            // (the notes, a description), as are the values.
            if text.contains('\n') || text.contains('\t') {
                continue;
            }
            lines.push_str(&format!("{name}\t{text}\n"));
        }
    }
    std::fs::write(path, lines).unwrap();
}

#[test]
fn every_control_drawn_before_the_tabs_is_in_some_tab() {
    let before = baseline();
    assert!(!before.is_empty(), "the baseline is there");
    let mut missing = Vec::new();
    for (name, mut show, id) in fixtures() {
        let Some(want) = before.get(name) else {
            panic!("no baseline for {name}");
        };
        let have = all_tabs(&mut show, id);
        for w in want {
            if !have.contains(w) {
                missing.push(format!("{name}: {w}"));
            }
        }
    }
    assert!(missing.is_empty(), "not in any tab:\n{}", missing.join("\n"));
}
