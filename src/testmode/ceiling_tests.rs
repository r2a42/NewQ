//! The ceiling's stepper, judge, words and estimate, driven by a clock and
//! numbers the tests own.

use super::*;
use crate::show::{ContinueMode, CueKind, CueType, GroupMode, Show, Transition};
use std::path::PathBuf;

fn h264(size: Size) -> Load {
    Load::Video {
        codec: "h264".into(),
        size,
    }
}

fn hap(size: Size) -> Load {
    Load::Video {
        codec: "hap".into(),
        size,
    }
}

/// A step that measured `secs` with nothing wrong.
fn clean(secs: f64) -> StepStats {
    StepStats {
        ready: true,
        ready_secs: 1.0,
        measured_secs: secs,
        pictures: 360,
        frames_shown: 180,
        looks: 1500,
        longest_gap_ms: 20.0,
        ..StepStats::default()
    }
}

/// Late frames on a display.
fn late(secs: f64) -> StepStats {
    StepStats {
        seen_late: 40,
        ..clean(secs)
    }
}

/// Runs a stepper against a made-up computer: `keeps(family, count)` says
/// whether it keeps up. Ticks the test's own clock by `dt`; every layer is
/// playing `ready_after` seconds into a step (None: never). Returns the
/// counts played, in order, and when it ended.
fn drive(
    s: &mut Stepper,
    keeps: impl Fn(usize, u32) -> bool,
    ready_after: Option<f64>,
    dt: f64,
) -> (Vec<(usize, u32)>, f64) {
    let mut now = 0.0;
    let mut played = Vec::new();
    for _ in 0..100_000 {
        let Some((family, count)) = s.step() else {
            return (played, now);
        };
        if played.last() != Some(&(family, count)) || s.began() == Some(now) {
            played.push((family, count));
        }
        let ready = ready_after.is_some_and(|r| now - s.began().unwrap() >= r);
        match s.look(now, ready) {
            Look::Judge => {
                let measured = s.measuring_since().map_or(0.0, |m| (now - m).max(0.0));
                let stats = if !ready {
                    StepStats {
                        ready: false,
                        ready_secs: now - s.began().unwrap(),
                        ..StepStats::default()
                    }
                } else if keeps(family, count) {
                    clean(measured)
                } else {
                    late(measured)
                };
                let audio = s.results[family].load.is_audio();
                s.judged(now, judge(&stats, audio));
            }
            Look::Over => return (played, now),
            _ => {}
        }
        now += dt;
    }
    panic!("the stepper never ended");
}

#[test]
fn it_doubles_until_a_step_fails_then_halves_back_to_the_ceiling() {
    let mut s = Stepper::new(vec![h264(Size::Hd)], 0.0, TIME_LIMIT_SECS);
    let (played, _) = drive(&mut s, |_, n| n <= 5, Some(1.0), 0.25);
    let counts: Vec<u32> = played.iter().map(|p| p.1).collect();
    assert_eq!(counts, [1, 2, 4, 8, 6, 5]);
    let r = &s.results[0];
    assert_eq!(r.end, FamilyEnd::Found);
    assert_eq!(r.good.as_ref().map(|g| g.0), Some(5));
    assert_eq!(r.bad.as_ref().map(|b| b.0), Some(6));
    assert_eq!(r.ceiling(), Some((5, true)));
    assert_eq!(s.steps.len(), 6);
    // Each step was held long enough: ready, settled, then measured in full.
    for st in &s.steps {
        let measured = st.verdict.stats.measured_secs;
        assert!(measured >= HOLD - 0.3, "{measured}");
        assert!(st.ended - st.began >= 1.0 + SETTLE + HOLD - 0.3);
    }
    // Every other count up to the most, and just above it.
    let mut s = Stepper::new(vec![h264(Size::Hd)], 0.0, TIME_LIMIT_SECS);
    let (played, _) = drive(&mut s, |_, n| n <= 12, Some(1.0), 0.25);
    let counts: Vec<u32> = played.iter().map(|p| p.1).collect();
    assert_eq!(counts, [1, 2, 4, 8, 16, 12, 14, 13]);
    assert_eq!(s.results[0].ceiling(), Some((12, true)));
}

#[test]
fn the_ends_a_kind_of_load_can_come_to() {
    // Never failed: as many as the test plays, and the ceiling is higher.
    let mut s = Stepper::new(vec![h264(Size::Uhd)], 0.0, TIME_LIMIT_SECS);
    drive(&mut s, |_, _| true, Some(0.5), 0.25);
    assert_eq!(s.results[0].end, FamilyEnd::NeverFailed);
    assert_eq!(s.results[0].ceiling(), Some((MOST_UHD, false)));
    assert!(family_sentence(&s.results[0]).contains("the ceiling is higher"));
    // Not even one.
    let mut s = Stepper::new(vec![hap(Size::Uhd)], 0.0, TIME_LIMIT_SECS);
    let (played, _) = drive(&mut s, |_, _| false, Some(0.5), 0.25);
    assert_eq!(played, [(0, 1)]);
    assert_eq!(s.results[0].end, FamilyEnd::FailedFirst);
    assert_eq!(s.results[0].ceiling(), Some((0, true)));
    assert!(
        family_sentence(&s.results[0])
            .starts_with("couldn't keep up with even 1 layer of 4K Hap: frames were late"),
        "{}",
        family_sentence(&s.results[0])
    );
    // Never ready: failed after the limit, with that reason.
    let mut s = Stepper::new(vec![h264(Size::Hd)], 0.0, TIME_LIMIT_SECS);
    let (_, ended) = drive(&mut s, |_, _| true, None, 0.5);
    assert_eq!(s.results[0].end, FamilyEnd::FailedFirst);
    assert!(ended >= READY_LIMIT);
    let why = s.results[0].bad.as_ref().unwrap().1.why();
    assert!(
        why.starts_with("the layers weren't all playing after 20 s"),
        "{why}"
    );
}

#[test]
fn the_time_limit_holds_and_is_shared_between_the_kinds() {
    let loads = vec![
        h264(Size::Hd),
        hap(Size::Hd),
        h264(Size::Uhd),
        hap(Size::Uhd),
        Load::Audio { per: 8 },
    ];
    // A computer that keeps up with everything: each kind doubles to its most.
    let limit = 200.0;
    let mut s = Stepper::new(loads.clone(), 0.0, limit);
    let (_, ended) = drive(&mut s, |_, _| true, Some(1.0), 0.25);
    assert!(ended <= limit + 0.5, "ended at {ended}");
    // Each kind had its share: none of them took all the time.
    for (i, r) in s.results.iter().enumerate() {
        let spent: f64 = s
            .steps
            .iter()
            .filter(|st| st.family == i)
            .map(|st| st.ended - st.began)
            .sum();
        assert!(spent <= limit / 2.0, "{} took {spent}", r.load.name());
        assert!(
            r.end != FamilyEnd::NotReached,
            "{} not reached",
            r.load.name()
        );
    }
    // Some ran out of time part way, and say so.
    let cut: Vec<&FamilyResult> = s
        .results
        .iter()
        .filter(|r| r.end == FamilyEnd::OutOfTime)
        .collect();
    assert!(!cut.is_empty());
    assert!(
        family_sentence(cut[0]).contains("at least"),
        "{}",
        family_sentence(cut[0])
    );
    // Far too little time: the later kinds are not tried, and said so.
    let mut s = Stepper::new(loads, 0.0, 30.0);
    let (_, ended) = drive(&mut s, |_, _| true, Some(1.0), 0.25);
    assert!(ended <= 30.5);
    assert_eq!(s.results.last().unwrap().end, FamilyEnd::NotReached);
    assert!(family_sentence(s.results.last().unwrap()).contains("not tried"));
    // A step is begun only when the whole of it fits: its wait to be
    // ready, its settling and its measuring.
    let whole = READY_LIMIT + SETTLE + HOLD;
    let s = Stepper::new(vec![h264(Size::Hd)], 0.0, whole - 0.5);
    assert!(s.over(), "no step fits: none begun");
    assert_eq!(s.results[0].end, FamilyEnd::NotReached);
    let s = Stepper::new(vec![h264(Size::Hd)], 0.0, whole);
    assert_eq!(s.step(), Some((0, 1)));
}

#[test]
fn the_time_running_out_while_getting_ready_is_no_failure() {
    // A step never ready (a slow computer), its layers still starting when
    // the deadline comes: not judged, so the kind ran out of time.
    let timing = Timing {
        ready_limit: 1000.0,
        ..Timing::default()
    };
    let mut s = Stepper::timed(vec![h264(Size::Hd)], 0.0, 1200.0, timing);
    // (A step begun with the whole of it fitting can't be cut; push the
    // clock past the deadline as a stalled computer would.)
    assert_eq!(s.look(10.0, false), Look::GettingReady);
    assert_eq!(s.look(1200.0, false), Look::Judge);
    assert!(s.out_of_time(1200.0));
    let v = judge(
        &StepStats {
            ready: false,
            ready_secs: 1200.0,
            cut_short: true,
            ..StepStats::default()
        },
        false,
    );
    assert!(!v.judged && !v.passed && v.reasons.is_empty(), "{v:?}");
    s.judged(1200.0, v);
    assert_eq!(s.results[0].end, FamilyEnd::OutOfTime);
    assert!(
        s.results[0].bad.is_none(),
        "not recorded as a step that failed"
    );
    assert_eq!(s.results[0].ceiling(), None);
    // Not ready by its own limit, with time left: that is a failure.
    let v = judge(
        &StepStats {
            ready: false,
            ready_secs: 20.0,
            ..StepStats::default()
        },
        false,
    );
    assert!(v.judged && !v.passed);
}

#[test]
fn stopping_keeps_what_was_learnt_and_leaves_the_rest_untried() {
    let mut s = Stepper::new(vec![h264(Size::Hd), hap(Size::Hd)], 0.0, TIME_LIMIT_SECS);
    let mut now = 0.0;
    // Two steps that keep up.
    for _ in 0..2 {
        while s.look(now, true) != Look::Judge {
            now += 0.5;
        }
        s.judged(now, judge(&clean(HOLD), false));
    }
    assert_eq!(s.step(), Some((0, 4)));
    s.stop(now);
    assert!(s.over());
    assert_eq!(s.look(now, true), Look::Over);
    assert_eq!(s.results[0].end, FamilyEnd::Stopped);
    assert_eq!(s.results[1].end, FamilyEnd::NotReached);
    assert_eq!(
        family_sentence(&s.results[0]),
        "kept up with 2 layers of 1080p H.264 at least (the test was stopped before more was tried)"
    );
}

#[test]
fn a_steps_numbers_are_judged_with_the_reasons_in_words() {
    let ok = judge(&clean(HOLD), false);
    assert!(ok.passed && ok.judged && ok.reasons.is_empty(), "{ok:?}");
    assert_eq!(ok.why(), "it kept up");
    // A few dropped frames pass, and are said.
    let few = judge(
        &StepStats {
            frames_dropped: 3,
            ..clean(HOLD)
        },
        false,
    );
    assert!(few.passed);
    assert_eq!(few.aside(), " (3 dropped frames)");
    let cases: [(StepStats, &str); 8] = [
        (
            late(HOLD),
            "frames were late on a display (40 of 360 new pictures, 11.1%)",
        ),
        (
            StepStats {
                frames_dropped: 20,
                ..clean(HOLD)
            },
            "frames were dropped (20 of 200, 10.0%)",
        ),
        (
            StepStats {
                behind: 200,
                worst_lag_ms: 120.0,
                ..clean(HOLD)
            },
            "decoding fell behind (up to 120 ms late)",
        ),
        (
            StepStats {
                worst_lag_ms: 400.0,
                ..clean(HOLD)
            },
            "decoding fell behind (up to 400 ms late)",
        ),
        (
            StepStats {
                stalls: 1,
                longest_gap_ms: 600.0,
                ..clean(HOLD)
            },
            "the main loop stalled (the longest 600 ms)",
        ),
        (
            StepStats {
                audio_errors: 2,
                ..clean(HOLD)
            },
            "the sound dropped out 2 times",
        ),
        (
            StepStats {
                audio_load: Some(950),
                ..clean(HOLD)
            },
            "mixing the sound took 95% of its time",
        ),
        (
            StepStats {
                problems: vec!["Cue 3: video failed: no frames".into()],
                ..clean(HOLD)
            },
            "the engine said: Cue 3: video failed: no frames",
        ),
    ];
    for (stats, words) in cases {
        let v = judge(&stats, false);
        assert!(!v.passed && v.judged, "{words}");
        assert_eq!(v.why(), words);
    }
    // A display that drew nothing (no monitor ticked) judges the rest.
    let unseen = judge(
        &StepStats {
            pictures: 0,
            seen_late: 0,
            ..clean(HOLD)
        },
        false,
    );
    assert!(unseen.passed);
    // A handful of late pictures out of thousands is no failure.
    let stray = judge(
        &StepStats {
            pictures: 3600,
            seen_late: 5,
            ..clean(HOLD)
        },
        false,
    );
    assert!(stray.passed);
    // Two reasons at once.
    let both = judge(
        &StepStats {
            stalls: 1,
            longest_gap_ms: 300.0,
            ..late(HOLD)
        },
        false,
    );
    assert!(
        both.why().contains(") and the main loop stalled"),
        "{}",
        both.why()
    );
    // Too short to say, unless it already failed.
    let short = judge(&clean(1.0), false);
    assert!(!short.judged && !short.passed);
    assert!(judge(&late(1.0), false).judged);
    // Sounds that never all played.
    let unready = judge(
        &StepStats {
            ready: false,
            ready_secs: 20.0,
            ..StepStats::default()
        },
        true,
    );
    assert_eq!(unready.why(), "the sounds weren't all playing after 20 s");
    // Not ready because the engine said why: that is the reason, alone.
    let broken = judge(
        &StepStats {
            ready: false,
            problems: vec!["Cue 9 (Sound 1): no audio output device".into()],
            ..StepStats::default()
        },
        true,
    );
    assert_eq!(
        broken.why(),
        "the engine said: Cue 9 (Sound 1): no audio output device"
    );
}

#[test]
fn a_step_that_is_plainly_failing_can_end_early() {
    assert!(!clearly_failing(&clean(EARLY_AFTER)));
    assert!(
        !clearly_failing(&late(EARLY_AFTER)),
        "late frames are judged at the end"
    );
    assert!(clearly_failing(&StepStats {
        worst_lag_ms: 1500.0,
        ..clean(EARLY_AFTER)
    }));
    assert!(clearly_failing(&StepStats {
        stalls: 2,
        ..clean(EARLY_AFTER)
    }));
    assert!(clearly_failing(&StepStats {
        memory_over: true,
        ..clean(EARLY_AFTER)
    }));
}

/// A result made by hand: kept `good`, not `bad`.
fn result(
    load: Load,
    good: Option<u32>,
    bad: Option<(u32, StepStats)>,
    end: FamilyEnd,
) -> FamilyResult {
    FamilyResult {
        load,
        good: good.map(|n| (n, judge(&clean(HOLD), false))),
        bad: bad.map(|(n, s)| (n, judge(&s, false))),
        end,
    }
}

#[test]
fn the_result_is_said_in_one_sentence() {
    let results = vec![
        FamilyResult {
            good: Some((
                6,
                judge(
                    &StepStats {
                        frames_dropped: 7,
                        frames_shown: 2000,
                        ..clean(HOLD)
                    },
                    false,
                ),
            )),
            ..result(
                h264(Size::Hd),
                None,
                Some((
                    7,
                    StepStats {
                        stalls: 1,
                        longest_gap_ms: 400.0,
                        ..clean(HOLD)
                    },
                )),
                FamilyEnd::Found,
            )
        },
        result(
            hap(Size::Uhd),
            Some(3),
            Some((4, late(HOLD))),
            FamilyEnd::Found,
        ),
    ];
    assert_eq!(
        headline(&results),
        "This computer kept up with 6 layers of 1080p H.264 (7 dropped frames) and 3 layers of 4K Hap; at 4 layers of 4K Hap frames were late on a display (40 of 360 new pictures, 11.1%)."
    );
    assert_eq!(
        family_sentence(&results[1]),
        "kept up with 3 layers of 4K Hap; at 4 layers of 4K Hap frames were late on a display (40 of 360 new pictures, 11.1%)"
    );
    let f = findings(&results, &["Only decoding was measured.".into()]);
    assert_eq!(f.len(), 3);
    assert!(f[0].text.starts_with("Kept up with 6 layers") && f[0].text.ends_with('.'));
    assert!(f.iter().all(|f| f.severity == Severity::Note));
    // Sound, and a kind that never failed.
    let more = vec![
        result(h264(Size::Hd), Some(16), None, FamilyEnd::NeverFailed),
        result(
            Load::Audio { per: 8 },
            Some(4),
            Some((
                8,
                StepStats {
                    audio_errors: 1,
                    ..clean(HOLD)
                },
            )),
            FamilyEnd::OutOfTime,
        ),
    ];
    assert_eq!(
        headline(&more),
        "This computer kept up with 16 layers of 1080p H.264 or more and 32 sound channels (4 sounds of 8); at 64 sound channels (8 sounds of 8) the sound dropped out 1 time."
    );
    assert!(family_sentence(&more[1]).contains("before the steps between were tried"));
    // Nothing kept up.
    let none = vec![result(
        hap(Size::Uhd),
        None,
        Some((1, late(HOLD))),
        FamilyEnd::FailedFirst,
    )];
    assert_eq!(
        headline(&none),
        "This computer couldn't keep up with even 1 layer of 4K Hap."
    );
    assert_eq!(
        headline(&[result(hap(Size::Uhd), None, None, FamilyEnd::NotReached)]),
        "Nothing was measured long enough to say."
    );
}

#[test]
fn the_csv_has_a_row_per_step() {
    let mut s = Stepper::new(
        vec![h264(Size::Hd), Load::Audio { per: 8 }],
        0.0,
        TIME_LIMIT_SECS,
    );
    drive(
        &mut s,
        |f, n| if f == 0 { n <= 2 } else { n <= 1 },
        Some(1.0),
        0.5,
    );
    let text = csv(&s.results, &s.steps);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], CSV_HEADER);
    assert_eq!(lines.len(), 1 + s.steps.len());
    let cols = CSV_HEADER.split(',').count();
    assert!(lines[1].starts_with("1080p-h264,1,,0.0,"), "{}", lines[1]);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("audio-8ch,2,16,") && l.contains(",failed,"))
    );
    for l in &lines[1..] {
        // (The reasons are quoted; they hold commas.)
        let before = l.split(",\"").next().unwrap();
        assert_eq!(before.split(',').count(), cols - 1, "{l}");
    }
}

#[test]
fn the_kinds_are_put_in_order_and_kept_to_the_most() {
    let mut made = vec![
        Load::Audio { per: 8 },
        hap(Size::Uhd),
        h264(Size::Uhd),
        Load::Video {
            codec: "prores".into(),
            size: Size::Hd,
        },
        hap(Size::Hd),
        h264(Size::Hd),
        h264(Size::Hd),
    ];
    let f = families(made.clone());
    let names: Vec<String> = f.iter().map(Load::slug).collect();
    assert_eq!(
        names,
        [
            "1080p-h264",
            "1080p-hap",
            "1080p-prores",
            "4k-h264",
            "4k-hap",
            "audio-8ch"
        ]
    );
    // Too many: the show's own codecs go first.
    for codec in ["hevc", "dnxhd", "mpeg4"] {
        made.push(Load::Video {
            codec: codec.into(),
            size: Size::Uhd,
        });
    }
    let f = families(made);
    assert_eq!(f.len(), MOST_FAMILIES);
    assert!(f.contains(&hap(Size::Uhd)) && f.contains(&Load::Audio { per: 8 }));
    assert_eq!(Size::of(1920, 1080), Size::Hd);
    assert_eq!(Size::of(1920, 1200), Size::Hd);
    assert_eq!(Size::of(2560, 1440), Size::Uhd);
    assert_eq!(Size::of(0, 0), Size::Hd);
    assert_eq!(h264(Size::Hd).words(1), "1 layer of 1080p H.264");
    assert_eq!(codec_words("weird"), "WEIRD");
}

#[test]
fn a_ceiling_with_untried_steps_between_is_only_a_lower_bound() {
    // The time ran out with 5, 6 and 7 untried: at least 4, not exactly.
    let r = result(
        h264(Size::Hd),
        Some(4),
        Some((8, late(HOLD))),
        FamilyEnd::OutOfTime,
    );
    assert_eq!(r.ceiling(), Some((4, false)));
    let r = result(
        h264(Size::Hd),
        Some(4),
        Some((5, late(HOLD))),
        FamilyEnd::Found,
    );
    assert_eq!(r.ceiling(), Some((4, true)));
    let r = result(
        h264(Size::Hd),
        Some(4),
        Some((5, late(HOLD))),
        FamilyEnd::OutOfTime,
    );
    assert_eq!(r.ceiling(), Some((4, true)), "next to each other: exact");
}

// ----- The estimate -----

/// A show's cue on file `name`, as the made-up probe reads it.
fn add(
    show: &mut Show,
    ty: CueType,
    name: &str,
    f: impl FnOnce(&mut crate::show::Cue),
) -> crate::show::CueId {
    let at = show.cues.len();
    let mut c = show.make_cue(ty, Some(PathBuf::from(name)), at);
    f(&mut c);
    let id = c.id;
    show.cues.push(c);
    id
}

/// Files named "<codec>-<size>[-<secs>s]" or "sound-<channels>ch".
fn probe(p: &Path) -> Option<Clip> {
    let name = p.to_string_lossy().into_owned();
    let parts: Vec<&str> = name.split('-').collect();
    if parts[0] == "sound" {
        let ch = parts[1].trim_end_matches("ch").parse().ok()?;
        return Some(Clip {
            codec: String::new(),
            width: 0,
            height: 0,
            channels: ch,
            duration: Some(60.0),
        });
    }
    let (w, h) = match parts.get(1).copied()? {
        "4k" => (3840, 2160),
        "small" => (640, 360),
        _ => (1920, 1080),
    };
    Some(Clip {
        codec: parts[0].into(),
        width: w,
        height: h,
        channels: 0,
        duration: parts
            .get(2)
            .and_then(|s| s.trim_end_matches('s').parse().ok()),
    })
}

fn looping(c: &mut crate::show::Cue) {
    let m = c.kind.media_mut().unwrap();
    m.loop_media = true;
    m.loop_count = 0;
}

fn on_layer(c: &mut crate::show::Cue, layer: i32, transition: Transition) {
    let m = c.kind.media_mut().unwrap();
    m.layer = layer;
    m.transition = transition;
}

#[test]
fn the_shows_heaviest_moment_is_estimated_from_its_cues() {
    let mut show = Show::default();
    // A looping 4K Hap background, then a GO that adds two 1080p H.264 clips
    // over it at once (auto-continue), then a cut that replaces layer 1 only.
    add(&mut show, CueType::Video, "hap-4k", |c| {
        looping(c);
        on_layer(c, 0, Transition::FadeIn);
    });
    add(&mut show, CueType::Video, "h264-1080p-30s", |c| {
        on_layer(c, 1, Transition::FadeIn);
        c.continue_mode = ContinueMode::AutoContinue;
    });
    add(&mut show, CueType::Video, "h264-1080p-30s", |c| {
        on_layer(c, 2, Transition::FadeIn);
    });
    add(&mut show, CueType::Video, "h264-1080p-30s", |c| {
        on_layer(c, 1, Transition::Cut);
    });
    let m = moments(&show, probe);
    let heaviest = m.iter().max_by_key(|m| m.layers.len()).unwrap();
    assert_eq!(heaviest.layers.len(), 3, "{m:?}");
    assert_eq!(heaviest.display, "Display 1");
    assert_eq!(
        heaviest.layer_words(),
        "2 layers of 1080p H.264 and 1 of 4K Hap"
    );
    assert!(heaviest.at.starts_with("cue 2"), "{}", heaviest.at);
    // The last cue: the background still loops under it.
    assert_eq!(m.last().unwrap().layers.len(), 2);
    // A cut with the show's layers not kept apart replaces the background too.
    show.own_layers = false;
    let m = moments(&show, probe);
    assert_eq!(m.last().unwrap().layers.len(), 1);
    show.own_layers = true;
    // A stop cue for everything takes the loop away.
    let stop_at = show.cues.len();
    let stop = show.make_cue(CueType::Stop, None, stop_at);
    show.cues.push(stop);
    add(&mut show, CueType::Video, "prores-1080p-10s", |_| {});
    let m = moments(&show, probe);
    let last = m.last().unwrap();
    assert_eq!(last.layer_words(), "1 layer of 1080p ProRes");
    // A disarmed cue and one whose file couldn't be read aren't counted.
    add(&mut show, CueType::Video, "h264-1080p", |c| {
        c.armed = false;
        c.continue_mode = ContinueMode::AutoContinue;
    });
    let at = show.cues.len();
    let unknown = show.make_cue(CueType::Video, Some(PathBuf::from("")), at);
    show.cues.push(unknown);
    let before = moments(&show, probe).len();
    assert!(before >= m.len());
    // A cue of a kind this NewQ can't read is passed over.
    let mut odd = show.make_cue(CueType::Wait, None, show.cues.len());
    odd.kind = CueKind::Unknown(serde_json::json!({"Hologram": {}}));
    show.cues.push(odd);
    let _ = moments(&show, probe);
}

#[test]
fn a_film_split_on_a_timeline_and_cuts_in_one_go_dont_stack() {
    // One 60 s film cut into three pieces on a timeline, butted together:
    // each plays its own in to out point, so one at a time.
    let mut show = Show::default();
    let list = show.add_list("Programme");
    if let Some(l) = show.lists.iter_mut().find(|l| l.id == list) {
        l.timeline = Some(Default::default());
    }
    for (at, from, to) in [(0.0, 0.0, 20.0), (20.0, 20.0, 40.0), (40.0, 40.0, 60.0)] {
        add(&mut show, CueType::Video, "h264-1080p-60s", |c| {
            c.list = list;
            c.pre_wait = at;
            let m = c.kind.media_mut().unwrap();
            m.start = from;
            m.end = Some(to);
            m.transition = Transition::Cut;
        });
    }
    let m = moments(&show, probe);
    assert_eq!(m.iter().map(|m| m.layers.len()).max(), Some(1), "{m:?}");
    // At double speed a 20 s piece is over in 10: two pieces 15 s apart
    // don't meet.
    let mut show = Show::default();
    for at in [0.0, 15.0] {
        add(&mut show, CueType::Video, "h264-1080p-60s", |c| {
            c.pre_wait = at;
            c.continue_mode = ContinueMode::AutoContinue;
            let m = c.kind.media_mut().unwrap();
            m.end = Some(20.0);
            m.rate.value = 2.0;
        });
    }
    let m = moments(&show, probe);
    assert_eq!(m.iter().map(|m| m.layers.len()).max(), Some(1), "{m:?}");
    // A chain of auto-continued cuts on one display: each replaces the one
    // before as it comes in, in the same GO.
    let mut show = Show::default();
    for _ in 0..3 {
        add(&mut show, CueType::Video, "h264-1080p", |c| {
            c.continue_mode = ContinueMode::AutoContinue;
            on_layer(c, 0, Transition::Cut);
        });
    }
    let m = moments(&show, probe);
    assert_eq!(m.iter().map(|m| m.layers.len()).max(), Some(1), "{m:?}");
    // Fading in on top in the same GO still stacks.
    let mut show = Show::default();
    for layer in 0..3 {
        add(&mut show, CueType::Video, "h264-1080p", |c| {
            c.continue_mode = ContinueMode::AutoContinue;
            on_layer(c, layer, Transition::FadeIn);
        });
    }
    let m = moments(&show, probe);
    assert_eq!(m.iter().map(|m| m.layers.len()).max(), Some(3));
    // A loop of two passes over 10 s of a film lasts 20 s.
    let mut show = Show::default();
    let list = show.add_list("Programme");
    if let Some(l) = show.lists.iter_mut().find(|l| l.id == list) {
        l.timeline = Some(Default::default());
    }
    // (On tracks of their own: on one track the later would cross over the earlier.)
    for (track, at) in [0.0, 15.0].into_iter().enumerate() {
        add(&mut show, CueType::Video, "h264-1080p-60s", |c| {
            c.list = list;
            c.pre_wait = at;
            on_layer(c, track as i32, Transition::FadeIn);
            let m = c.kind.media_mut().unwrap();
            m.end = Some(10.0);
            m.loop_media = true;
            m.loop_count = 2;
        });
    }
    let m = moments(&show, probe);
    assert_eq!(m.iter().map(|m| m.layers.len()).max(), Some(2));
}

#[test]
fn a_display_s_heaviest_time_is_its_weightiest_not_its_most_layers() {
    // At 0 s three small pictures; at 30 s one 4K film and nothing else.
    let mut show = Show::default();
    let group = add(&mut show, CueType::Group, "", |_| {});
    for (i, at) in [0.0, 0.0, 0.0].into_iter().enumerate() {
        add(&mut show, CueType::Video, "h264-small-20s", |c| {
            c.parent = Some(group);
            c.pre_wait = at;
            on_layer(c, i as i32, Transition::FadeIn);
        });
    }
    add(&mut show, CueType::Video, "hap-4k-20s", |c| {
        c.parent = Some(group);
        c.pre_wait = 30.0;
    });
    let m = moments(&show, probe);
    let pictures = m.iter().find(|m| !m.layers.is_empty()).unwrap();
    assert_eq!(pictures.layer_words(), "1 layer of 4K Hap", "{m:?}");
}

#[test]
fn a_show_with_no_video_or_no_sound_has_nothing_to_compare_and_says_nothing_wrong() {
    let results = vec![
        result(
            h264(Size::Hd),
            Some(6),
            Some((7, late(HOLD))),
            FamilyEnd::Found,
        ),
        result(
            Load::Audio { per: 8 },
            Some(4),
            Some((8, late(HOLD))),
            FamilyEnd::Found,
        ),
    ];
    // No cues at all, or only a wait and a stop.
    let mut show = Show::default();
    assert!(moments(&show, probe).is_empty());
    assert!(margin(&moments(&show, probe), &results).is_empty());
    let at = show.cues.len();
    let wait = show.make_cue(CueType::Wait, None, at);
    show.cues.push(wait);
    let at = show.cues.len();
    let stop = show.make_cue(CueType::Stop, None, at);
    show.cues.push(stop);
    assert!(margin(&moments(&show, probe), &results).is_empty());
    // Sound only: only the sound is compared.
    add(&mut show, CueType::Audio, "sound-8ch", |_| {});
    let f = margin(&moments(&show, probe), &results);
    assert_eq!(f.len(), 1);
    assert!(
        f[0].text.contains("plays 8 sound channels at once"),
        "{}",
        f[0].text
    );
    // And nothing measured at all (no sound device, no clip made).
    assert!(margin(&[], &[]).is_empty());
}

#[test]
fn a_group_and_a_timeline_count_what_overlaps_in_time() {
    let mut show = Show::default();
    let group = add(&mut show, CueType::Group, "", |c| {
        if let CueKind::Group(g) = &mut c.kind {
            g.mode = GroupMode::Timeline;
        }
    });
    // Three 10 s clips at 0, 5 and 20 s: at most two at once.
    for (i, at) in [0.0, 5.0, 20.0].into_iter().enumerate() {
        add(&mut show, CueType::Video, "h264-4k-10s", |c| {
            c.parent = Some(group);
            c.pre_wait = at;
            on_layer(c, i as i32, Transition::FadeIn);
        });
    }
    // Sounds: two 8-channel files together.
    add(&mut show, CueType::Audio, "sound-8ch", |c| {
        c.continue_mode = ContinueMode::AutoContinue;
    });
    add(&mut show, CueType::Audio, "sound-8ch", |_| {});
    let m = moments(&show, probe);
    let pictures = m.iter().find(|m| !m.layers.is_empty()).unwrap();
    assert_eq!(pictures.layer_words(), "2 layers of 4K H.264");
    let sound = m.iter().find(|m| m.channels > 0).unwrap();
    assert_eq!(sound.channels, 16);
    // A timeline list: its clips by their times.
    let mut show = Show::default();
    let list = show.add_list("Programme");
    if let Some(l) = show.lists.iter_mut().find(|l| l.id == list) {
        l.timeline = Some(Default::default());
    }
    for (track, at) in [0.0, 2.0, 4.0].into_iter().enumerate() {
        add(&mut show, CueType::Video, "hap-1080p-5s", |c| {
            c.list = list;
            c.pre_wait = at;
            on_layer(c, track as i32, Transition::FadeIn);
        });
    }
    // On one track, each crossing over the one before: one at a time.
    for c in show.cues.iter_mut().filter(|c| c.list == list) {
        on_layer(c, 0, Transition::Crossfade);
    }
    let m = moments(&show, probe);
    assert_eq!(m.iter().map(|m| m.layers.len()).max(), Some(1));
    for (track, c) in show.cues.iter_mut().filter(|c| c.list == list).enumerate() {
        on_layer(c, track as i32, Transition::FadeIn);
    }
    let m = moments(&show, probe);
    assert_eq!(m.iter().map(|m| m.layers.len()).max(), Some(3));
}

#[test]
fn the_margin_says_when_the_show_is_near_or_over_the_ceiling() {
    let results = vec![
        result(
            h264(Size::Hd),
            Some(6),
            Some((7, late(HOLD))),
            FamilyEnd::Found,
        ),
        result(
            hap(Size::Uhd),
            Some(3),
            Some((4, late(HOLD))),
            FamilyEnd::Found,
        ),
        result(
            Load::Audio { per: 8 },
            Some(32),
            None,
            FamilyEnd::NeverFailed,
        ),
    ];
    let moment = |layers: Vec<(&str, Size)>| Moment {
        at: "cue 12 (Opening)".into(),
        display: "Display 1".into(),
        layers: layers
            .into_iter()
            .map(|(c, s)| {
                let (w, h) = s.dims();
                ShowLayer::of(c, w, h)
            })
            .collect(),
        channels: 0,
    };
    // Two 4K Hap and one 1080p H.264: 2/3 + 1/6 = 83%: near.
    let m = vec![moment(vec![
        ("hap", Size::Uhd),
        ("hap", Size::Uhd),
        ("h264", Size::Hd),
    ])];
    let f = margin(&m, &results);
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].severity, Severity::Problem);
    assert_eq!(
        f[0].text,
        "Your show's heaviest moment (estimated from its cues): cue 12 (Opening) puts 2 layers of 4K Hap and 1 of 1080p H.264 on Display 1 at once. That is about 83% of what this computer kept up with: near its ceiling, with little to spare."
    );
    // Over.
    let m = vec![moment(vec![("hap", Size::Uhd); 4])];
    let f = margin(&m, &results);
    assert!(
        f[0].text.contains("about 133%") && f[0].text.contains("over its ceiling"),
        "{}",
        f[0].text
    );
    assert_eq!(f[0].severity, Severity::Problem);
    // Room to spare; the heaviest of several is the one judged.
    let m = vec![
        moment(vec![("h264", Size::Hd)]),
        moment(vec![("h264", Size::Hd), ("h264", Size::Hd)]),
    ];
    let f = margin(&m, &results);
    assert_eq!(f[0].severity, Severity::Note);
    assert!(
        f[0].text.contains("about 33%") && f[0].text.contains("room to spare"),
        "{}",
        f[0].text
    );
    // Over a lower bound is not proven: a Note, in measured numbers.
    let bound = vec![result(
        hap(Size::Uhd),
        Some(3),
        Some((8, late(HOLD))),
        FamilyEnd::OutOfTime,
    )];
    let f = margin(&[moment(vec![("hap", Size::Uhd); 4])], &bound);
    assert_eq!(f[0].severity, Severity::Note, "{}", f[0].text);
    assert!(
        f[0].text.contains(
            "measured keeping up with at least 3 layers of 4K Hap (the moment needs about 4)"
        ) && f[0].text.contains("isn't proven"),
        "{}",
        f[0].text
    );
    let never = vec![result(
        hap(Size::Uhd),
        Some(8),
        None,
        FamilyEnd::NeverFailed,
    )];
    let f = margin(&[moment(vec![("hap", Size::Uhd); 7])], &never);
    assert_eq!(
        f[0].severity,
        Severity::Note,
        "near a lower bound isn't near: {}",
        f[0].text
    );
    assert!(f[0].text.contains("at most 88%"), "{}", f[0].text);
    // A heavier moment with a kind not measured is named, beside the one compared.
    let both = vec![
        moment(vec![("h264", Size::Hd)]),
        moment(vec![("prores", Size::Uhd), ("prores", Size::Uhd)]),
    ];
    let f = margin(&both, &results);
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f[0].text.contains("about 17%"), "{}", f[0].text);
    assert!(
        f[1].text.contains("2 layers of 4K ProRes")
            && f[1].text.contains("4K ProRes wasn't measured"),
        "{}",
        f[1].text
    );
    // A kind not measured is said, not compared.
    let m = vec![moment(vec![("prores", Size::Hd)])];
    let f = margin(&m, &results);
    assert!(
        f[0].text
            .ends_with("It isn't compared: 1080p ProRes wasn't measured here."),
        "{}",
        f[0].text
    );
    // Sound, against a kind that never failed: an upper bound.
    let m = vec![Moment {
        at: "cue 3".into(),
        display: String::new(),
        layers: Vec::new(),
        channels: 64,
    }];
    let f = margin(&m, &results);
    assert!(
        f[0].text.contains("plays 64 sound channels at once") && f[0].text.contains("at most 25%"),
        "{}",
        f[0].text
    );
    // A kind that couldn't play even one is over.
    let none = vec![result(
        hap(Size::Uhd),
        None,
        Some((1, late(HOLD))),
        FamilyEnd::FailedFirst,
    )];
    let f = margin(&[moment(vec![("hap", Size::Uhd)])], &none);
    assert!(
        f[0].text.contains("more than this computer kept up with"),
        "{}",
        f[0].text
    );
    // A small picture weighs less than a full 1080p layer.
    let small = Moment {
        layers: vec![ShowLayer::of("h264", 640, 360); 6],
        ..moment(Vec::new())
    };
    let f = margin(&[small], &results);
    assert!(f[0].text.contains("about 11%"), "{}", f[0].text);
    assert_eq!(ShowLayer::of("h264", 16, 16).weight, LEAST_WEIGHT);
    // A kind that couldn't be played at all (no sound device) was not measured.
    let silent = vec![FamilyResult {
        bad: Some((
            1,
            judge(
                &StepStats {
                    ready: false,
                    problems: vec!["Cue 9: The requested audio device is not available.".into()],
                    ..StepStats::default()
                },
                true,
            ),
        )),
        ..result(Load::Audio { per: 8 }, None, None, FamilyEnd::FailedFirst)
    }];
    assert!(silent[0].unplayable());
    assert_eq!(silent[0].ceiling(), None);
    assert_eq!(
        family_sentence(&silent[0]),
        "sound: not measured, it couldn't be played (the engine said: Cue 9: The requested audio device is not available)"
    );
    assert_eq!(
        headline(&silent),
        "Nothing was measured long enough to say."
    );
    let sound = Moment {
        channels: 2,
        ..moment(Vec::new())
    };
    let f = margin(&[sound], &silent);
    assert!(
        f[0].text.contains(
            "plays 2 sound channels at once. It isn't compared: sound wasn't measured here."
        ),
        "{}",
        f[0].text
    );
    // The show's kinds, the most used first.
    let kinds = show_kinds(&[moment(vec![
        ("hap", Size::Uhd),
        ("prores", Size::Hd),
        ("prores", Size::Hd),
    ])]);
    assert_eq!(kinds[0], ("prores".to_string(), Size::Hd));
}
