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

/// A camera cue on the test pattern, whose "sound" is a 440 Hz tone, played
/// on a sound card the test mixes (`ManualMix`), at the pace of the clock.
fn camera_with_sound(sound: bool, volume_db: f32) -> Option<(Engine, Show, ManualMixer, CueId)> {
    let (ff, _) = crate::media::test_media("tone_5s.wav")?;
    let (audio, mix) = crate::media::audio::AudioOut::with_manual_device();
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    e.audio = audio;
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Camera, None, 0);
    if let CueKind::Camera(cam) = &mut c.kind {
        cam.device = crate::show::TEST_PATTERN_DEVICE.into();
        cam.width = 320;
        cam.height = 180;
        cam.sound = sound;
        cam.media.transition = crate::show::Transition::Cut;
        cam.media.fade_in = 0.0;
        cam.media.volume_db = volume_db;
    }
    let id = c.id;
    show.cues.push(c);
    Some((
        e,
        show,
        ManualMixer {
            mix,
            began: None,
            done: 0,
        },
        id,
    ))
}

/// Mixes as a sound card would, in step with the clock (`ManualMix`).
struct ManualMixer {
    mix: crate::media::audio::ManualMix,
    began: Option<Instant>,
    done: u64,
}

impl ManualMixer {
    /// Mix whatever the clock says is due, 10 ms at a time; each buffer's
    /// left channel to `heard`.
    fn mix_due(&mut self, heard: &mut Vec<Vec<f32>>) {
        let began = *self.began.get_or_insert_with(Instant::now);
        let due = (began.elapsed().as_secs_f64() * 100.0) as u64;
        while self.done < due {
            self.mix.mix(480);
            heard.push(self.mix.last().iter().step_by(2).copied().collect());
            self.done += 1;
        }
    }
}

#[test]
fn a_cameras_sound_plays_with_its_picture_at_its_level() {
    let Some((mut e, show, mut mixer, id)) = camera_with_sound(true, -6.0) else {
        return;
    };
    let out = show.outputs[0].id;
    e.playhead = Some(id);
    e.go(&show);
    let mut heard: Vec<Vec<f32>> = Vec::new();
    run_until(&mut e, &show, "the picture", |e| {
        mixer.mix_due(&mut heard);
        !e.layers(out).is_empty()
    });
    // Its sound: the tone, whole 10 ms buffers of it (a buffer the clock
    // got to before the sound had arrived has silence in it), at -6 dB.
    // FFmpeg's sine is at 1/8, and its one channel is spread over the two at
    // -3 dB each: 0.125 x 0.5 x 0.707 = 0.044.
    let mut whole: Vec<Vec<f32>> = Vec::new();
    run_until(&mut e, &show, "a tenth of a second of its sound", |_| {
        mixer.mix_due(&mut heard);
        whole.extend(
            heard
                .drain(..)
                .filter(|b| b.iter().filter(|s| **s == 0.0).count() < 4),
        );
        whole.len() >= 10
    });
    for b in &whole {
        let peak = b.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        assert!((0.04..=0.049).contains(&peak), "peak {peak}");
        // 440 Hz: about 8.8 sign changes in 10 ms.
        let crossings = b
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        assert!((6..=12).contains(&crossings), "{crossings} crossings");
    }
    assert_eq!(mixer.mix.voices(), 1);
    // Stopped, the sound goes with the picture.
    e.stop_all(0.0);
    e.tick(&show, 0.01);
    mixer.mix.mix(480);
    assert_eq!(mixer.mix.voices(), 0);
}

/// A camera's live sound is no file's sound: a show network's timing of a
/// start (`net_started_sound`, the chain's backdating) isn't changed by it.
#[test]
fn a_cameras_sound_is_not_a_started_sound_for_the_show_networks_timing() {
    let Some((mut e, show, mut mixer, id)) = camera_with_sound(true, 0.0) else {
        return;
    };
    let out = show.outputs[0].id;
    let mark = e.net_mark();
    e.playhead = Some(id);
    e.go(&show);
    let mut heard: Vec<Vec<f32>> = Vec::new();
    run_until(&mut e, &show, "the picture", |e| {
        mixer.mix_due(&mut heard);
        !e.layers(out).is_empty()
    });
    assert_eq!(mixer.mix.voices(), 1, "it has its sound");
    assert!(!e.net_started_sound(&show, &mark, 1.0));
}

#[test]
fn a_camera_without_its_sound_plays_nothing_on_the_sound_card() {
    let Some((mut e, show, mut mixer, id)) = camera_with_sound(false, 0.0) else {
        return;
    };
    let out = show.outputs[0].id;
    e.playhead = Some(id);
    e.go(&show);
    let mut heard: Vec<Vec<f32>> = Vec::new();
    run_until(&mut e, &show, "the picture", |e| {
        mixer.mix_due(&mut heard);
        !e.layers(out).is_empty()
    });
    // A voice would have been made with the camera, before its picture: the
    // card has been asked for buffers since, and has none to mix.
    mixer.mix.mix(480);
    heard.push(mixer.mix.last().to_vec());
    assert_eq!(mixer.mix.voices(), 0, "no voice is made");
    assert!(heard.iter().flatten().all(|s| *s == 0.0));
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

/// The uniform's number at byte `at` (`show::shader::uniform_bytes`).
fn uniform(e: &Engine, out: OutputId, at: usize) -> Option<f32> {
    match e.layers(out).first().map(|l| &l.source) {
        Some(LayerSource::Shader(s)) => {
            let b = &s.uniforms;
            Some(f32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]))
        }
        _ => None,
    }
}

fn shader_show(file: &std::path::Path) -> (Show, CueId, CueId) {
    let mut show = Show::default();
    let mut c = show.make_cue(CueType::Shader, None, 0);
    if let CueKind::Shader(s) = &mut c.kind {
        s.media.file = file.to_path_buf();
        s.media.transition = crate::show::Transition::Cut;
        s.media.fade_in = 0.0;
        s.media.rate = crate::show::Animated::new(2.0);
        s.params
            .insert("glow".into(), crate::show::ParamValue::Number(0.8));
    }
    let id = c.id;
    show.cues.push(c);
    let mut f = show.make_cue(CueType::Fade, None, 1);
    if let CueKind::Fade(f) = &mut f.kind {
        f.target = Some(id);
        f.duration = 1.0;
        f.curve = crate::show::Curve::Linear;
        f.opacity = None;
        f.volume_db = None;
        f.stop_target = false;
        f.shader
            .insert("glow".into(), crate::show::ParamValue::Number(0.0));
    }
    let fade = f.id;
    show.cues.push(f);
    (show, id, fade)
}

/// A shader cue plays as a layer whose uniforms are its own time at its
/// speed, its display's size and its parameters, and a fade cue moves a
/// parameter: on the engine's own clock (fixed ticks), no graphics card.
#[test]
fn a_shader_cue_plays_on_its_own_time_and_a_fade_moves_its_parameter() {
    let dir = std::env::temp_dir().join(format!("newq_test_shader_engine_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("wash.wgsl");
    std::fs::write(&file, crate::show::shader::EXAMPLE).unwrap();
    let (show, id, fade) = shader_show(&file);
    let out = show.outputs[0].id;
    let mut e = Engine::for_tests();
    e.output_sizes.insert(out, (640, 360));
    assert!(!e.plays_shaders());
    e.playhead = Some(id);
    e.go(&show);
    assert!(e.plays_shaders());
    // Up once its file has been read (on a thread).
    let t0 = Instant::now();
    while uniform(&e, out, 0).is_none() {
        assert!(t0.elapsed() < Duration::from_secs(20), "never up");
        std::thread::sleep(Duration::from_millis(5));
        e.tick(&show, 0.0);
    }
    let a = |e: &Engine| e.active.iter().find(|a| a.cue_id == id).unwrap().elapsed;
    let frame = |e: &Engine| match e.layers(out).first().map(|l| &l.source) {
        Some(LayerSource::Shader(s)) => s.frame,
        _ => 0,
    };
    e.tick(&show, 0.5);
    let f0 = frame(&e);
    e.tick(&show, 0.5);
    assert!(frame(&e) > f0, "a new picture as the time moves");
    // Twice the cue's time (its speed is 2), the speed, the display's size.
    let t = a(&e);
    assert!((uniform(&e, out, 0).unwrap() - (2.0 * t) as f32).abs() < 1e-4);
    assert_eq!(uniform(&e, out, 4), Some(2.0));
    assert_eq!(
        (uniform(&e, out, 8), uniform(&e, out, 12)),
        (Some(640.0), Some(360.0))
    );
    // glow is the cue's 0.8, tint the file's default.
    assert_eq!(uniform(&e, out, 16), Some(0.8));
    assert_eq!(uniform(&e, out, 32), Some(0.2));
    // The fade takes glow to 0 over a second, from where it is.
    e.fire(&show, fade);
    e.tick(&show, 0.5);
    let half = uniform(&e, out, 16).unwrap();
    assert!((half - 0.4).abs() < 0.02, "half way: {half}");
    e.tick(&show, 0.6);
    assert_eq!(uniform(&e, out, 16), Some(0.0));
    // The show paused: the time stands, and so does the picture.
    e.set_paused(true);
    let (frozen, f1) = (uniform(&e, out, 0), frame(&e));
    e.tick(&show, 0.5);
    assert_eq!((uniform(&e, out, 0), frame(&e)), (frozen, f1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fade fired before the shader's file has been read is kept and runs once
/// it is; once a fade is over, a change to the cue's own value (on its page,
/// while it plays) is used again.
#[test]
fn an_early_fade_is_kept_and_a_finished_one_lets_the_cues_value_back() {
    let dir = std::env::temp_dir().join(format!("newq_test_shader_fade_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("wash.wgsl");
    std::fs::write(&file, crate::show::shader::EXAMPLE).unwrap();
    let (mut show, id, fade) = shader_show(&file);
    let out = show.outputs[0].id;
    let mut e = Engine::for_tests();
    e.output_sizes.insert(out, (640, 360));
    e.playhead = Some(id);
    e.go(&show);
    // At once, before the file can have been read.
    e.fire(&show, fade);
    let t0 = Instant::now();
    while uniform(&e, out, 0).is_none() {
        assert!(t0.elapsed() < Duration::from_secs(20), "never up");
        std::thread::sleep(Duration::from_millis(5));
        e.tick(&show, 0.0);
    }
    e.tick(&show, 0.5);
    let half = uniform(&e, out, 16).unwrap();
    assert!(half < 0.8, "the fade runs: {half}");
    e.tick(&show, 0.6);
    assert_eq!(uniform(&e, out, 16), Some(0.0), "and ends where it went");
    // Unchanged on the page: the fade's value stays.
    e.tick(&show, 0.1);
    assert_eq!(uniform(&e, out, 16), Some(0.0));
    // Changed on the page: the cue's value.
    if let CueKind::Shader(s) = &mut show.cues[0].kind {
        s.params
            .insert("glow".into(), crate::show::ParamValue::Number(0.6));
    }
    e.tick(&show, 0.1);
    assert_eq!(uniform(&e, out, 16), Some(0.6));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_shader_cue_whose_file_is_missing_says_so_and_does_not_play() {
    let (show, id, _) = shader_show(std::path::Path::new("/no/such/place/wash.wgsl"));
    let out = show.outputs[0].id;
    let mut e = Engine::for_tests();
    e.playhead = Some(id);
    e.go(&show);
    let t0 = Instant::now();
    while e.active.iter().any(|a| a.cue_id == id) {
        assert!(t0.elapsed() < Duration::from_secs(20), "never ended");
        std::thread::sleep(Duration::from_millis(5));
        e.tick(&show, 0.02);
    }
    assert!(e.layers(out).is_empty());
    assert!(
        e.messages.iter().any(|(_, m)| m.contains("can't read")),
        "{:?}",
        e.messages
    );
}
