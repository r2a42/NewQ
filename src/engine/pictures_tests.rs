//! The engine's side of the "live and generated pictures" release, with real
//! FFmpeg: deinterlacing a file and a camera, a live source's sound, and the
//! shader cue. Cameras are FFmpeg's test pattern standing in; no real camera,
//! capture card or NDI source has been tried.

use super::*;
use crate::show::{CueType, Deinterlace, Show};
use std::time::{Duration, Instant};

/// Tick in real time (decoders run on threads) until `cond` holds.
pub(super) fn run_until(
    e: &mut Engine,
    show: &Show,
    what: &str,
    mut cond: impl FnMut(&mut Engine) -> bool,
) {
    let t0 = Instant::now();
    let mut last = Instant::now();
    while !cond(e) {
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
        let now = Instant::now();
        e.tick(show, now.duration_since(last).as_secs_f64());
        last = now;
    }
}

fn video_cue(show: &mut Show, file: &std::path::Path, d: Deinterlace) -> CueId {
    let mut c = show.make_cue(CueType::Video, Some(file.to_path_buf()), show.cues.len());
    let m = c.kind.media_mut().unwrap();
    m.transition = crate::show::Transition::Cut;
    m.fade_in = 0.0;
    m.deinterlace = d;
    let id = c.id;
    show.cues.push(c);
    id
}

/// The first `n` pictures a video cue shows on display `out`, each once,
/// with their times.
type Shown = Vec<(f64, Vec<u8>)>;
fn pictures(e: &mut Engine, show: &Show, out: OutputId, n: usize) -> (Shown, (u32, u32)) {
    let mut got: Shown = Vec::new();
    let mut size = (0, 0);
    let mut last_serial = 0;
    run_until(e, show, "pictures", |e| {
        if let Some(LayerSource::Video(p)) = e.layers(out).first().map(|l| &l.source)
            && p.serial != last_serial
            && let Some(f) = p.current()
        {
            last_serial = p.serial;
            size = (p.width, p.height);
            got.push((f.pts, f.data.clone()));
        }
        got.len() >= n
    });
    (got, size)
}

#[test]
fn an_interlaced_file_is_deinterlaced_by_default_and_not_when_off() {
    let Some((ff, _)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let Some(clip) = crate::media::interlaced_clip(&ff) else {
        return;
    };
    let mut comb = Vec::new();
    for d in [Deinterlace::Auto, Deinterlace::Off] {
        let mut e = Engine::for_tests();
        e.ff = Some(ff.clone());
        let mut show = Show::default();
        let out = show.outputs[0].id;
        e.output_sizes.insert(out, (320, 240));
        let id = video_cue(&mut show, &clip, d);
        e.playhead = Some(id);
        e.go(&show);
        let (frames, (w, h)) = pictures(&mut e, &show, out, 8);
        let mean = frames
            .iter()
            .map(|(_, f)| crate::media::combing(f, w as usize, h as usize))
            .sum::<f64>()
            / frames.len() as f64;
        comb.push(mean);
        e.stop_all(0.0);
    }
    assert!(
        comb[0] < comb[1] / 2.0,
        "Automatic {:.2} against Off {:.2}",
        comb[0],
        comb[1]
    );
}

#[test]
fn a_progressive_file_shows_the_same_pixels_with_deinterlacing_automatic_or_off() {
    let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
        return;
    };
    let mut seen = Vec::new();
    for d in [Deinterlace::Auto, Deinterlace::Off] {
        let mut e = Engine::for_tests();
        e.ff = Some(ff.clone());
        let mut show = Show::default();
        let out = show.outputs[0].id;
        e.output_sizes.insert(out, (320, 180));
        let id = video_cue(&mut show, &clip, d);
        e.playhead = Some(id);
        e.go(&show);
        seen.push(pictures(&mut e, &show, out, 6));
        e.stop_all(0.0);
    }
    assert_eq!(seen[0].1, seen[1].1);
    // (Played in real time, a tick may pass a frame over: the frames of the
    // same time are compared.)
    let mut same = 0;
    for (t, a) in &seen[0].0 {
        if let Some((_, b)) = seen[1].0.iter().find(|(u, _)| u == t) {
            assert!(a == b, "the picture at {t} s differs");
            same += 1;
        }
    }
    assert!(same >= 2, "only {same} pictures of the same time");
}
