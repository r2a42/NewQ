use super::*;

/// Intro 0..1 once, a loop 1..3 until devamped, an outro 3..4 once.
fn vamp() -> Plan {
    Plan::new(0.0, 4.0, &[(1.0, 1), (3.0, 0)], Some(1), None)
}

#[test]
fn markers_cut_the_cue_into_slices_with_their_plays() {
    let p = vamp();
    assert_eq!(
        p.slices,
        [
            Slice {
                from: 0.0,
                to: 1.0,
                plays: Some(1)
            },
            Slice {
                from: 1.0,
                to: 3.0,
                plays: None
            },
            Slice {
                from: 3.0,
                to: 4.0,
                plays: Some(1)
            },
        ]
    );
    // Out of order, outside, too near or not a number: left out.
    let odd = Plan::new(
        0.5,
        4.0,
        &[
            (3.0, 2),
            (f64::NAN, 1),
            (0.55, 1),
            (9.0, 1),
            (2.0, 1),
            (3.95, 1),
        ],
        None,
        None,
    );
    let cuts: Vec<(f64, f64, Option<u32>)> =
        odd.slices.iter().map(|s| (s.from, s.to, s.plays)).collect();
    assert_eq!(
        cuts,
        [(0.5, 2.0, Some(1)), (2.0, 3.0, Some(2)), (3.0, 4.0, None)]
    );
    // No markers: one slice, as a plain loop.
    assert_eq!(Plan::new(1.0, 3.0, &[], Some(3), None).slices.len(), 1);
}

#[test]
fn a_course_goes_round_a_slice_until_devamped_then_on() {
    let p = vamp();
    let none = Leaves::default();
    assert_eq!(p.total(&none), None);
    // 0.5 s: the intro. 1.5 s: the loop's first pass. 6.2 s: its third pass.
    let at = |t| p.at(t, &none).unwrap();
    assert_eq!((at(0.5).slice, at(0.5).pass, at(0.5).file), (0, 0, 0.5));
    assert_eq!((at(1.5).slice, at(1.5).pass, at(1.5).file), (1, 0, 1.5));
    let x = at(6.2);
    assert_eq!((x.slice, x.pass, x.start, x.end), (1, 2, 5.0, Some(7.0)));
    assert!((x.file - 2.2).abs() < 1e-9);
    // Devamped at 6.2 s (0.8 s before the pass ends, under the margin): it
    // leaves after the pass after (the fourth), at 9 s, and the outro follows.
    let d = p.devamp(6.2, DEVAMP_MARGIN, &none).unwrap();
    assert_eq!(
        d,
        Devamp {
            slice: 1,
            passes: 4,
            at: 9.0
        }
    );
    // With room before the end of the pass, the pass playing is the last.
    let d = p.devamp(5.5, DEVAMP_MARGIN, &none).unwrap();
    assert_eq!((d.passes, d.at), (3, 7.0));
    let mut l = Leaves::default();
    l.set(d.slice, d.passes);
    assert_eq!(p.total(&l), Some(1.0 + 3.0 * 2.0 + 1.0));
    let o = p.at(7.5, &l).unwrap();
    assert_eq!((o.slice, o.pass, o.file), (2, 0, 3.5));
    assert_eq!(p.at(8.0, &l), None, "over");
    // A devamp acts on the slice playing now: in the intro (which doesn't go
    // round) it does nothing, even with the loop within the margin.
    assert_eq!(p.devamp(0.0, 0.5, &none), None);
    assert_eq!(p.devamp(0.5, DEVAMP_MARGIN, &none), None);
    assert_eq!(p.devamp(0.99, DEVAMP_MARGIN, &none), None);
    // A counted slice whose last pass is within the margin: nothing to shorten.
    let counted = Plan::new(0.0, 3.0, &[(1.0, 3)], Some(1), None);
    assert_eq!(counted.devamp(1.5, DEVAMP_MARGIN, &none), None);
    assert_eq!(
        counted.devamp(0.5, DEVAMP_MARGIN, &none).map(|d| d.passes),
        Some(2)
    );
    // Once left, the slice's last pass goes round no more.
    assert_eq!(p.devamp(5.5, DEVAMP_MARGIN, &l), None);
}

#[test]
fn passes_follow_each_other_and_counts_end_a_slice() {
    let p = Plan::new(0.0, 3.0, &[(1.0, 3)], Some(2), None);
    let l = Leaves::default();
    assert_eq!(p.total(&l), Some(3.0 + 4.0));
    let mut place = p.at(0.0, &l).unwrap();
    let mut seen = vec![(place.slice, place.pass, place.start)];
    while let Some(n) = p.after(&place, &l) {
        seen.push((n.slice, n.pass, n.start));
        place = n;
    }
    assert_eq!(
        seen,
        [
            (0, 0, 0.0),
            (0, 1, 1.0),
            (0, 2, 2.0),
            (1, 0, 3.0),
            (1, 1, 5.0)
        ]
    );
    // A counted slice devamped in its first pass leaves after it.
    let d = p.devamp(0.1, 0.0, &l).unwrap();
    assert_eq!((d.slice, d.passes, d.at), (0, 1, 1.0));
}

#[test]
fn the_last_slice_devamped_ends_where_it_is_or_plays_on() {
    // A loop to the end, devamped: the cue ends at the end of the pass playing,
    // even close to it (no margin: nothing more is read).
    let p = Plan::new(0.0, 2.0, &[(1.0, 1)], None, None);
    let none = Leaves::default();
    let d = p.devamp(2.9, DEVAMP_MARGIN, &none).unwrap();
    assert_eq!((d.slice, d.passes, d.at), (1, 2, 3.0));
    // Playing on: past the out point to the end of the file (6 s) once left,
    // the margin kept.
    let on = Plan::new(0.0, 2.0, &[(1.0, 1)], None, Some(6.0));
    assert_eq!(on.tail_to, Some(6.0));
    let d = on.devamp(2.9, DEVAMP_MARGIN, &none).unwrap();
    assert_eq!((d.slice, d.passes, d.at), (1, 3, 4.0));
    let mut l = Leaves::default();
    l.set(1, 3);
    assert_eq!(on.total(&l), Some(4.0 + 4.0));
    let t = on.at(5.0, &l).unwrap();
    assert_eq!((t.slice, t.end, t.file), (2, None, 3.0));
    // No tail for a last slice that doesn't loop until devamped.
    assert_eq!(Plan::new(0.0, 2.0, &[], Some(2), Some(6.0)).tail_to, None);
}

#[test]
fn leaves_cross_the_network_as_pairs() {
    let mut l = Leaves::default();
    l.set(2, 5);
    assert_eq!(l.pairs(), [[2, 5]]);
    assert_eq!(Leaves::from_pairs(&l.pairs()), l);
    assert!(Leaves::from_pairs(&[[9999, 1]]).is_empty());
    let c = Course::new(vamp(), Leaves::default());
    c.take_leaves(&l);
    assert_eq!(c.leaves().of(2), Some(5));
}

#[test]
fn units_are_counted_from_the_course_start() {
    // Each pass is cut from whole-course boundaries: no drift over passes.
    let per = 48_000.0;
    let len = 1.0 / 3.0;
    let mut total = 0;
    for k in 0..300u32 {
        let a = units(f64::from(k) * len, per);
        let b = units(f64::from(k + 1) * len, per);
        total += b - a;
    }
    assert_eq!(total, units(300.0 * len, per));
}

#[test]
fn an_envelope_is_flat_outside_its_points_and_eased_between() {
    use crate::show::{Curve, Keyframe};
    let k = |t, v| Keyframe {
        t,
        v,
        curve: Curve::Linear,
    };
    let e = Envelope::new(&[k(2.0, -6.0), k(1.0, 0.0), k(3.0, -60.0)]).unwrap();
    assert_eq!(e.db(0.0), 0.0);
    assert_eq!(e.db(1.5), -3.0);
    assert_eq!(e.db(2.0), -6.0);
    assert_eq!(e.gain(1.0), 1.0);
    assert!((e.gain(2.0) - 0.501_187).abs() < 1e-5);
    assert_eq!(e.gain(4.0), 0.0, "silent at the floor");
    assert!(Envelope::new(&[]).is_none());
    // A level past the editor's range (a file edited by hand) is kept to it.
    let loud = Envelope::new(&[k(0.0, 200.0)]).unwrap();
    assert_eq!(loud.db(0.0), crate::show::ENVELOPE_MAX_DB);
    assert!(Envelope::new(&[k(f64::NAN, 0.0)]).is_none());
}

#[test]
fn the_engine_ends_a_course_at_its_length_only_when_its_last_slice_was_devamped_with_nothing_after()
{
    let leave = |plan: Plan, slice: usize, passes: u32| {
        let c = Course::new(plan, Leaves::default());
        assert!(!c.ends_by_devamp(), "nothing devamped yet");
        let mut l = Leaves::default();
        l.set(slice, passes);
        c.take_leaves(&l);
        c.ends_by_devamp()
    };
    // A last slice until devamped, or counted (4 plays), devamped: ended by the engine.
    assert!(leave(Plan::new(0.0, 2.0, &[(1.0, 1)], None, None), 1, 2));
    assert!(leave(Plan::new(0.0, 2.0, &[(1.0, 1)], Some(4), None), 1, 2));
    // A slice before the last devamped: the course ends by itself.
    assert!(!leave(
        Plan::new(0.0, 3.0, &[(1.0, 0), (2.0, 1)], Some(1), None),
        0,
        2
    ));
    // Played on to the end of the file: ends by itself.
    assert!(!leave(
        Plan::new(0.0, 2.0, &[(1.0, 1)], None, Some(6.0)),
        1,
        2
    ));
}

/// A decoder that can't be started for a slice's next pass is said as the
/// cue's error, not passed over in silence.
#[test]
fn a_decoder_that_cant_be_started_is_said() {
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let children = super::super::playback::Children::new();
    let error = Arc::new(Mutex::new(None));
    // 0.5..1.5 twice, at 100 units a second: 100 units (400 bytes) a pass.
    let plan = Plan::new(0.5, 1.5, &[], Some(2), None);
    let calls = AtomicUsize::new(0);
    let mut feed = CourseFeed::start(
        &children,
        &error,
        Course::new(plan, Leaves::default()),
        0.0,
        100.0,
        move |_from| {
            let mut c = if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                let mut c = Command::new("sh");
                c.args(["-c", "head -c 400 /dev/zero"]);
                c
            } else {
                Command::new("/nonexistent/newq-test-decoder")
            };
            c.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c
        },
    )
    .unwrap();
    let mut buf = [0u8; 4];
    let mut steps = 0;
    while feed.step(&mut |out| std::io::Read::read_exact(out, &mut buf).is_ok()) != Step::End {
        steps += 1;
        assert!(steps < 1000);
    }
    let said = error.lock().clone().expect("said");
    assert!(said.contains("couldn't be started"), "{said}");
    children.close();
}
