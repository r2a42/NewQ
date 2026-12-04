//! Image sequences played as video (`media::sequence`), with real FFmpeg and
//! frames made here: each frame a colour of its own, so the picture on the
//! display says which frame it is. The cue's time is a clock the test owns
//! (`tick_shared`); the test holds it in the middle of a frame and waits for
//! the decoders to have that frame, so no tolerance of a frame is needed.

use super::*;
use crate::media::ffmpeg::Ffmpeg;
use crate::show::{CueType, ImageSequence, Show};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// FFmpeg, or None (the test skips) unless `NEWQ_REQUIRE_MEDIA` is set.
pub(super) fn ffmpeg() -> Option<Ffmpeg> {
    let ff = Ffmpeg::locate();
    if ff.is_none() && std::env::var_os("NEWQ_REQUIRE_MEDIA").is_some() {
        panic!("NEWQ_REQUIRE_MEDIA is set but FFmpeg wasn't found");
    }
    ff
}

/// Frame `i`'s colour (and its transparency, for the frames that have one).
pub(super) fn colour(i: u32) -> [u8; 4] {
    [
        (10 + 20 * (i % 12)) as u8,
        (230 - 17 * (i % 12)) as u8,
        ((i * 37 + 5) % 250) as u8,
        (60 + 15 * (i % 12)) as u8,
    ]
}

/// A folder of its own for a test.
pub(super) fn folder(name: &str) -> PathBuf {
    let n = format!("{:?}", std::thread::current().id()).replace(['(', ')'], "");
    let d = std::env::temp_dir().join(format!("newq_seq_{name}_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `count` PNG frames from number `first`, `w` x `h`, each of `colour(i)`
/// (with its transparency when `alpha`): `shot_%04d.png` in `dir`.
pub(super) fn make_frames(
    dir: &Path,
    first: u32,
    count: u32,
    alpha: bool,
    w: u32,
    h: u32,
) -> PathBuf {
    for i in 0..count {
        let c = colour(i);
        let name = dir.join(format!("shot_{:04}.png", first + i));
        if alpha {
            image::RgbaImage::from_pixel(w, h, image::Rgba(c))
                .save(&name)
                .unwrap();
        } else {
            image::RgbImage::from_pixel(w, h, image::Rgb([c[0], c[1], c[2]]))
                .save(&name)
                .unwrap();
        }
    }
    dir.join("shot_%04d.png")
}

fn sequence_cue(show: &mut Show, file: &Path, seq: ImageSequence) -> CueId {
    let mut c = show.make_cue(CueType::Video, Some(file.to_path_buf()), show.cues.len());
    let m = c.kind.media_mut().unwrap();
    m.transition = crate::show::Transition::Cut;
    m.fade_in = 0.0;
    m.fade_out = 0.0;
    m.sequence = Some(seq);
    let id = c.id;
    show.cues.push(c);
    id
}

/// The picture a cue shows on `out`: (is RGBA, its matrix, the first pixel's
/// bytes as the pipe carries them, the frame's time).
fn shown(e: &Engine, out: OutputId) -> Option<(bool, ColorMatrix, Vec<u8>, f64)> {
    match e.layers(out).first().map(|l| &l.source) {
        Some(LayerSource::Video(p)) => p.current().map(|f| {
            let first = if p.rgba {
                f.data[..4].to_vec()
            } else {
                // Y, then U and V of the first pixel (planar 4:2:0).
                let (w, h) = (p.width as usize, p.height as usize);
                vec![f.data[0], f.data[w * h], f.data[w * h + w * h / 4]]
            };
            (p.rgba, p.matrix, first, f.pts)
        }),
        _ => None,
    }
}

fn close(a: &[u8], b: &[u8], by: u8) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= by)
}

/// What went wrong, for a test's panic: the engine's messages and each
/// playing picture's FFmpeg error (its stderr).
fn why(e: &Engine) -> String {
    let errors: Vec<String> = e
        .active
        .iter()
        .filter_map(|a| match &a.kind {
            ActiveKind::Video(v) => v.player.error(),
            _ => None,
        })
        .collect();
    format!("messages {:?}; FFmpeg {errors:?}", e.messages)
}

/// Hold the test's clock at `now` and tick (in real time, the decoders run
/// on threads) until the picture is frame `want`. While waiting it may be
/// any of `allowed` (the frame before it, not yet replaced); any other
/// frame fails at once.
fn wait_for_frame(
    e: &mut Engine,
    show: &Show,
    out: OutputId,
    now: f64,
    want: u32,
    allowed: &[u32],
) {
    let t0 = Instant::now();
    loop {
        e.tick_shared(show, now);
        if let Some((rgba, _, px, pts)) = shown(e, out) {
            assert!(rgba, "a picture with transparency comes as RGBA");
            let is = |i: u32| close(&px, &colour(i), 1);
            if is(want) {
                return;
            }
            assert!(
                allowed.iter().any(|&i| is(i)),
                "at {now}: the picture {px:?} (time {pts}) is neither frame {want} nor one of \
                 {allowed:?}"
            );
        }
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "frame {want} never came at {now}: {}",
            why(e)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn engine_on(ff: Ffmpeg, show: &Show, size: (u32, u32)) -> (Engine, OutputId) {
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    let out = show.outputs[0].id;
    e.output_sizes.insert(out, size);
    (e, out)
}

#[test]
fn a_sequence_plays_its_frames_in_order_at_its_rate_with_their_transparency() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("order");
    let file = make_frames(&dir, 7, 12, true, 320, 180);
    let mut show = Show::default();
    let fps = 10.0;
    let id = sequence_cue(
        &mut show,
        &file,
        ImageSequence {
            start: 7,
            count: 12,
            fps,
        },
    );
    let (mut e, out) = engine_on(ff, &show, (320, 180));
    assert_eq!(
        e.cue_duration(&show, show.cue(id).unwrap()),
        Some(Some(1.2))
    );
    let base = 50.0;
    e.tick_shared(&show, base);
    e.playhead = Some(id);
    e.go(&show);
    for k in 0..12u32 {
        let now = base + (f64::from(k) + 0.5) / fps;
        let before: Vec<u32> = k.checked_sub(1).into_iter().collect();
        wait_for_frame(&mut e, &show, out, now, k, &before);
        let (_, _, _, pts) = shown(&e, out).unwrap();
        assert!(
            (pts - f64::from(k) / fps).abs() < 1e-6,
            "frame {k} is at {pts} s"
        );
    }
    let a = e.active.iter().find(|a| a.cue_id == id).unwrap();
    assert_eq!(a.duration, Some(1.2));
    // Past its last frame it ends (it doesn't hold, and there is no 13th).
    let t0 = Instant::now();
    let mut now = base + 1.25;
    while e.active.iter().any(|a| a.cue_id == id) {
        e.tick_shared(&show, now);
        if let Some((_, _, px, _)) = shown(&e, out) {
            assert!(close(&px, &colour(11), 1), "only the last frame: {px:?}");
        }
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "it never ended: {}",
            why(&e)
        );
        now += 0.01;
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_jump_lands_on_its_frame_and_a_loop_goes_round_to_the_first() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("seek_loop");
    let file = make_frames(&dir, 1, 10, true, 320, 180);
    let fps = 10.0;
    // A jump into the middle.
    let mut show = Show::default();
    let id = sequence_cue(
        &mut show,
        &file,
        ImageSequence {
            start: 1,
            count: 10,
            fps,
        },
    );
    let (mut e, out) = engine_on(ff.clone(), &show, (320, 180));
    let mut now = 10.0;
    e.tick_shared(&show, now);
    e.playhead = Some(id);
    e.go(&show);
    now += 0.05;
    wait_for_frame(&mut e, &show, out, now, 0, &[]);
    let instance = e.active.iter().find(|a| a.cue_id == id).unwrap().instance;
    // To 0.7 s: frame 7 (0.7 to 0.8 s). (A jump to the middle of a frame
    // lands on the next one, as in any video: FFmpeg's `-ss` lets go of a
    // frame that begins before it.)
    e.seek(&show, instance, 0.7).unwrap();
    // (Until the jump's decoders have their frame, the picture from before
    // it may go on: any frame up to the one it lands on.)
    wait_for_frame(&mut e, &show, out, now, 7, &[0, 1, 2, 3, 4, 5, 6]);
    now += 0.15;
    wait_for_frame(&mut e, &show, out, now, 8, &[7]);
    e.stop_all(0.0);

    // A loop of 4 frames goes round and round.
    let mut show = Show::default();
    let id = sequence_cue(
        &mut show,
        &file,
        ImageSequence {
            start: 3,
            count: 4,
            fps,
        },
    );
    show.cues[0].kind.media_mut().unwrap().loop_media = true;
    let (mut e, out) = engine_on(ff, &show, (320, 180));
    let base = 20.0;
    e.tick_shared(&show, base);
    e.playhead = Some(id);
    e.go(&show);
    // Frame numbers 3..=6 are the made frames 2..=5.
    for k in 0..11u32 {
        let now = base + (f64::from(k) + 0.5) / fps;
        let want = 2 + k % 4;
        let before: Vec<u32> = k.checked_sub(1).map(|p| 2 + p % 4).into_iter().collect();
        wait_for_frame(&mut e, &show, out, now, want, &before);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_opaque_sequence_keeps_its_colours() {
    let Some(ff) = ffmpeg() else { return };
    // A picture of 720 lines and more is taken to be BT.709, a smaller one
    // BT.601: both sizes, so the matrix the stills are made YUV with is the
    // one the compositor turns them back with.
    for (w, h) in [(320, 180), (1280, 720)] {
        let dir = folder(&format!("opaque_{h}"));
        let file = make_frames(&dir, 1, 3, false, w, h);
        let mut show = Show::default();
        let id = sequence_cue(
            &mut show,
            &file,
            ImageSequence {
                start: 1,
                count: 3,
                fps: 25.0,
            },
        );
        let (mut e, out) = engine_on(ff.clone(), &show, (w, h));
        e.tick_shared(&show, 5.0);
        e.playhead = Some(id);
        e.go(&show);
        let t0 = Instant::now();
        let (rgba, matrix, px) = loop {
            e.tick_shared(&show, 5.01);
            if let Some((rgba, m, px, _)) = shown(&e, out) {
                break (rgba, m, px);
            }
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "no picture: {}",
                why(&e)
            );
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(!rgba, "an opaque sequence comes as YUV");
        assert_eq!(
            matrix,
            if h >= 720 {
                ColorMatrix::Bt709
            } else {
                ColorMatrix::Bt601
            }
        );
        // Back to RGB as the compositor does (limited range).
        let (kr, kb) = match matrix {
            ColorMatrix::Bt709 => (0.2126, 0.0722),
            ColorMatrix::Bt2020 => (0.2627, 0.0593),
            ColorMatrix::Bt601 => (0.299, 0.114),
        };
        let kg = 1.0 - kr - kb;
        let y = (f64::from(px[0]) - 16.0) / 219.0;
        let u = (f64::from(px[1]) - 128.0) / 224.0;
        let v = (f64::from(px[2]) - 128.0) / 224.0;
        let r = y + 2.0 * (1.0 - kr) * v;
        let b = y + 2.0 * (1.0 - kb) * u;
        let g = (y - kr * r - kb * b) / kg;
        let got = [r, g, b].map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8);
        let want = colour(0);
        assert!(
            close(&got, &want[..3], 4),
            "{w}x{h}: {got:?} for {:?} (YUV {px:?})",
            &want[..3]
        );
        e.stop_all(0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn sixteen_bit_pictures_with_transparency_keep_it() {
    // Render output is often 16 bits a channel: each value here is an 8-bit
    // one times 257, so it comes to that 8-bit value exactly.
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("sixteen");
    for i in 0..3u32 {
        let c = colour(i).map(|v| u16::from(v) * 257);
        image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_pixel(320, 180, image::Rgba(c))
            .save(dir.join(format!("shot_{:04}.png", i + 1)))
            .unwrap();
    }
    let mut show = Show::default();
    let id = sequence_cue(
        &mut show,
        &dir.join("shot_%04d.png"),
        ImageSequence {
            start: 1,
            count: 3,
            fps: 10.0,
        },
    );
    let (mut e, out) = engine_on(ff, &show, (320, 180));
    let base = 30.0;
    e.tick_shared(&show, base);
    e.playhead = Some(id);
    e.go(&show);
    for k in 0..3u32 {
        let now = base + (f64::from(k) + 0.5) / 10.0;
        let before: Vec<u32> = k.checked_sub(1).into_iter().collect();
        wait_for_frame(&mut e, &show, out, now, k, &before);
    }
    e.stop_all(0.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_sequence_whose_frames_are_gone_says_so_and_does_not_play() {
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("gone");
    let mut show = Show::default();
    let id = sequence_cue(
        &mut show,
        &dir.join("shot_%04d.png"),
        ImageSequence {
            start: 1,
            count: 10,
            fps: 25.0,
        },
    );
    let (mut e, out) = engine_on(ff, &show, (320, 180));
    e.playhead = Some(id);
    e.go(&show);
    let t0 = Instant::now();
    while !e.messages.iter().any(|(_, m)| m.contains("not found")) {
        e.tick(&show, 0.01);
        assert!(t0.elapsed() < Duration::from_secs(30), "{:?}", e.messages);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(e.layers(out).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Stands in for a follower's store: the frames named by the primary's
/// paths arrive one by one (`arrived` of them), each then here at its real
/// place.
struct Arriving {
    real: PathBuf,
    arrived: std::sync::atomic::AtomicU32,
    store_links: std::sync::Arc<crate::net::store::links::Links>,
    /// Frames asked about, and whether any but the first was asked on the
    /// main loop's thread (`main`): never, they are looked at on a thread.
    asked: std::sync::atomic::AtomicU64,
    main: std::thread::ThreadId,
    asked_on_main: std::sync::atomic::AtomicBool,
}

impl crate::net::media::Finder for Arriving {
    fn local(&self, p: &Path) -> crate::net::media::Local {
        use crate::net::media::{Local, Transfer};
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // (The first frame is FFprobe's, read through the finder as any
        // file is; the others are only ever looked at together.)
        if std::thread::current().id() == self.main && !p.ends_with("shot_0001.png") {
            self.asked_on_main
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let n: u32 = name
            .trim_start_matches("shot_")
            .trim_end_matches(".png")
            .parse()
            .unwrap();
        if n <= self.arrived.load(std::sync::atomic::Ordering::SeqCst) {
            Local::Here(self.real.join(name))
        } else {
            Local::Transferring(Transfer {
                done: 0,
                total: 1000,
                eta_secs: None,
                known: true,
            })
        }
    }

    fn facts(&self, _: &Path) -> Option<crate::net::store::manifest::Facts> {
        None
    }

    fn generation(&self) -> u64 {
        u64::from(self.arrived.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn links(&self) -> Option<std::sync::Arc<crate::net::store::links::Links>> {
        Some(self.store_links.clone())
    }
}

#[test]
fn on_a_follower_a_sequence_waits_with_its_card_until_every_frame_is_here() {
    use std::sync::atomic::Ordering;
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("follower");
    let real = dir.join("real");
    std::fs::create_dir_all(&real).unwrap();
    make_frames(&real, 1, 8, true, 320, 180);
    let finder = std::sync::Arc::new(Arriving {
        real,
        arrived: std::sync::atomic::AtomicU32::new(0),
        store_links: crate::net::store::links::Links::new(dir.join("store").join("sequences")),
        asked: std::sync::atomic::AtomicU64::new(0),
        main: std::thread::current().id(),
        asked_on_main: std::sync::atomic::AtomicBool::new(false),
    });
    let mut show = Show::default();
    let id = sequence_cue(
        &mut show,
        Path::new("/Shows/Primary/frames/shot_%04d.png"),
        ImageSequence {
            start: 1,
            count: 8,
            fps: 10.0,
        },
    );
    show.cues[0].kind.media_mut().unwrap().loop_media = true;
    let (mut e, out) = engine_on(ff, &show, (320, 180));
    e.set_media_finder(Some(
        finder.clone() as std::sync::Arc<dyn crate::net::media::Finder>
    ));
    e.playhead = Some(id);
    e.go(&show);
    let t0 = Instant::now();
    let tick = |e: &mut Engine| {
        e.tick(&show, 0.01);
        std::thread::sleep(Duration::from_millis(2));
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "timed out: {}",
            why(e)
        );
    };
    while !e.cards().iter().any(|(c, t)| *c == id && t.is_some()) {
        tick(&mut e);
    }
    let card = e.cards()[0].1.clone().unwrap();
    assert_eq!(card.heading, "Media transferring");
    assert_eq!(card.name, "shot_%04d.png");
    // All but the last frame: still the card, never the frames. (The card
    // looks again about once a second; a look asks about every frame once.)
    let asked = finder.asked.load(Ordering::SeqCst);
    finder.arrived.store(7, Ordering::SeqCst);
    let partial = |e: &Engine| {
        e.active
            .iter()
            .any(|a| a.cue_id == id && matches!(a.kind, ActiveKind::Video(_)))
    };
    while finder.asked.load(Ordering::SeqCst) < asked + 8 {
        tick(&mut e);
        assert!(!partial(&e), "a partial sequence was played");
    }
    for _ in 0..20 {
        tick(&mut e);
        assert!(!partial(&e), "a partial sequence was played");
    }
    assert_eq!(e.cards().len(), 1);
    finder.arrived.store(8, Ordering::SeqCst);
    while !e
        .active
        .iter()
        .any(|a| a.cue_id == id && matches!(a.kind, ActiveKind::Video(_)) && !a.seeking())
    {
        tick(&mut e);
    }
    assert!(e.cards().is_empty());
    assert!(
        !finder.asked_on_main.load(Ordering::SeqCst),
        "the frames were looked at one by one on the main loop"
    );
    while shown(&e, out).is_none() {
        tick(&mut e);
    }
    let (_, _, px, _) = shown(&e, out).unwrap();
    assert!(
        (0..8).any(|i| close(&px, &colour(i), 1)),
        "one of its frames: {px:?}"
    );
    // Read from the frames put together beside the "store".
    let made: Vec<_> = std::fs::read_dir(dir.join("store").join("sequences"))
        .unwrap()
        .flatten()
        .filter(|d| !d.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert_eq!(made.len(), 1);
    let frames_there = std::fs::read_dir(made[0].path())
        .unwrap()
        .flatten()
        .filter(|f| !f.file_name().to_string_lossy().starts_with('.'))
        .count();
    assert_eq!(frames_there, 8);
    e.stop_all(0.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_sequence_whose_file_is_no_pattern_is_never_played() {
    // A frame stands as the cue's file, with a sequence: it is not played as
    // a film of that one picture, nor as frames.
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("no_pattern");
    make_frames(&dir, 1, 3, true, 320, 180);
    let mut show = Show::default();
    let id = sequence_cue(
        &mut show,
        &dir.join("shot_0001.png"),
        ImageSequence {
            start: 1,
            count: 3,
            fps: 25.0,
        },
    );
    let (mut e, out) = engine_on(ff, &show, (320, 180));
    e.playhead = Some(id);
    e.go(&show);
    let t0 = Instant::now();
    while !e.messages.iter().any(|(_, m)| m.contains("isn't played")) {
        e.tick(&show, 0.01);
        assert!(t0.elapsed() < Duration::from_secs(30), "{}", why(&e));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(e.layers(out).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A 16-bit PNG sequence sent to a display a 16-bit display shows is
/// decoded at 16 bits (`Engine::deep_outputs`, `deep.rs`): its frames are
/// RGBA of 16 bits a channel (`rgba64le`, for `Rgba16Unorm`), the stills'
/// own numbers, so frames that differ only below 8 bits (green 64 apart)
/// stay apart. The same sequence for an 8-bit display, and an 8-bit
/// sequence for a 16-bit one, are decoded at 8 as always (yuv420p).
#[test]
fn a_16_bit_sequence_is_decoded_at_16_bits_for_a_16_bit_display() {
    let Some(ff) = ffmpeg() else { return };
    let (w, h) = (64, 36);
    let deep_dir = folder("deep16");
    for i in 0..3u32 {
        image::ImageBuffer::<image::Rgb<u16>, Vec<u16>>::from_pixel(
            w,
            h,
            image::Rgb([0x6123, 0x6123 + 64 * i as u16, 0x6123]),
        )
        .save(deep_dir.join(format!("shot_{:04}.png", 1 + i)))
        .unwrap();
    }
    let deep_file = deep_dir.join("shot_%04d.png");
    let eight_file = make_frames(&folder("deep8"), 1, 3, false, w, h);
    let decoded = |file: &Path, deep: bool, at: f64| -> (bool, bool, usize, [u16; 4]) {
        let mut show = Show::default();
        let id = sequence_cue(
            &mut show,
            file,
            ImageSequence {
                start: 1,
                count: 3,
                fps: 25.0,
            },
        );
        let (mut e, out) = engine_on(ff.clone(), &show, (w, h));
        if deep {
            e.deep_outputs.insert(out);
        }
        e.tick_shared(&show, 5.0);
        e.playhead = Some(id);
        e.go(&show);
        let t0 = Instant::now();
        loop {
            e.tick_shared(&show, 5.0 + at);
            if let Some(LayerSource::Video(p)) = e.layers(out).first().map(|l| &l.source)
                && let Some(f) = p.current()
                && (f.pts - (at - 0.02)).abs() < 1e-6
            {
                let s = |i: usize| {
                    if p.deep {
                        u16::from_le_bytes([f.data[2 * i], f.data[2 * i + 1]])
                    } else {
                        u16::from(f.data[i])
                    }
                };
                return (p.deep, p.rgba, f.data.len(), [s(0), s(1), s(2), s(3)]);
            }
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "no picture: {}",
                why(&e)
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let samples = (w * h + 2 * (w / 2) * (h / 2)) as usize;
    for i in 0..3u16 {
        // The middle of frame i (25 a second).
        let (deep, rgba, len, px) = decoded(&deep_file, true, (f64::from(i) + 0.5) / 25.0);
        assert!(
            deep && rgba,
            "a 16-bit sequence for a 16-bit display is decoded as 16-bit RGBA"
        );
        assert_eq!(len, (w * h * 8) as usize);
        assert_eq!(px, [0x6123, 0x6123 + 64 * i, 0x6123, 0xffff], "frame {i}");
    }
    let (deep, rgba, len, _) = decoded(&deep_file, false, 0.02);
    assert!(
        !deep && !rgba && len == samples,
        "for an 8-bit display: 8 bits"
    );
    let (deep, rgba, len, _) = decoded(&eight_file, true, 0.02);
    assert!(
        !deep && !rgba && len == samples,
        "an 8-bit sequence: 8 bits"
    );
}

/// An EXR sequence (light past SDR white, made by FFmpeg here): for a
/// 16-bit display its frames are RGBA half floats (`VideoPlayer::float`,
/// for `Rgba16Float`), sRGB-encoded past 1 (`media::linear`), each frame
/// its own light; for an 8-bit display 8-bit RGBA clipped at white.
#[test]
fn an_exr_sequence_keeps_light_past_white_for_a_16_bit_display() {
    use crate::media::linear::{half_to_f32, srgb_encode};
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("exr_seq");
    let light = [0.5f32, 2.0, 4.0];
    for (i, v) in light.iter().enumerate() {
        let name = format!("shot_{:04}.exr", 1 + i);
        if crate::deep::still_tests::exr(&ff, &dir, &name, &[*v; 8], 4).is_none() {
            return;
        }
    }
    let file = dir.join("shot_%04d.exr");
    let decoded = |deep: bool, at: f64| -> (bool, bool, usize, Vec<u8>) {
        let mut show = Show::default();
        let id = sequence_cue(
            &mut show,
            &file,
            ImageSequence {
                start: 1,
                count: 3,
                fps: 25.0,
            },
        );
        let (mut e, out) = engine_on(ff.clone(), &show, (8, 4));
        if deep {
            e.deep_outputs.insert(out);
        }
        e.tick_shared(&show, 5.0);
        e.playhead = Some(id);
        e.go(&show);
        let t0 = Instant::now();
        loop {
            e.tick_shared(&show, 5.0 + at);
            if let Some(LayerSource::Video(p)) = e.layers(out).first().map(|l| &l.source)
                && let Some(f) = p.current()
                && (f.pts - (at - 0.02)).abs() < 1e-6
            {
                return (p.float, p.rgba, f.data.len(), f.data[..8].to_vec());
            }
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "no picture: {}",
                why(&e)
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    for (i, v) in light.iter().enumerate() {
        let (float, rgba, len, px) = decoded(true, (i as f64 + 0.5) / 25.0);
        assert!(float && rgba, "half floats for a 16-bit display");
        assert_eq!(len, 8 * 4 * 8);
        let red = half_to_f32(u16::from_le_bytes([px[0], px[1]]));
        let alpha = half_to_f32(u16::from_le_bytes([px[6], px[7]]));
        let want = srgb_encode(*v);
        assert!(
            (red - want).abs() <= want * 1e-3,
            "frame {i}: {red} for {want}"
        );
        assert_eq!(alpha, 1.0);
    }
    let (float, rgba, len, px) = decoded(false, 0.06);
    assert!(
        !float && rgba && len == 8 * 4 * 4,
        "8-bit RGBA for an 8-bit display"
    );
    assert_eq!(&px[..4], &[255, 255, 255, 255], "2.0 clipped at white");
}

/// An EXR sequence whose later frames differ from the first (another size;
/// alpha where the first has none): FFmpeg fits each to the first's size
/// and format, so every frame is whole, never a scrambled picture; such a
/// frame's light may come clipped at white (FFmpeg's converter), which is
/// the most it may differ by.
#[test]
fn a_mixed_exr_sequence_gives_whole_frames_never_scrambled_ones() {
    use crate::media::linear::{half_to_f32, srgb_encode};
    let Some(ff) = ffmpeg() else { return };
    let dir = folder("exr_mixed");
    let still = |name: &str, w: usize, alpha: bool| {
        let px = vec![[4.0f32, 4.0, 4.0, 1.0]; w];
        crate::deep::still_tests::exr_of(&ff, &dir, name, &px, 4, alpha, false)
    };
    if still("shot_0001.exr", 8, false).is_none()
        || still("shot_0002.exr", 12, false).is_none()
        || still("shot_0003.exr", 8, true).is_none()
    {
        return;
    }
    let file = dir.join("shot_%04d.exr");
    let mut show = Show::default();
    let id = sequence_cue(
        &mut show,
        &file,
        ImageSequence {
            start: 1,
            count: 3,
            fps: 25.0,
        },
    );
    let (mut e, out) = engine_on(ff.clone(), &show, (8, 4));
    e.deep_outputs.insert(out);
    e.tick_shared(&show, 5.0);
    e.playhead = Some(id);
    e.go(&show);
    for i in 0..3 {
        let at = (i as f64 + 0.5) / 25.0;
        let t0 = Instant::now();
        let (len, px) = loop {
            e.tick_shared(&show, 5.0 + at);
            if let Some(LayerSource::Video(p)) = e.layers(out).first().map(|l| &l.source)
                && let Some(f) = p.current()
                && (f.pts - (at - 0.02)).abs() < 1e-6
            {
                break (f.data.len(), f.data.clone());
            }
            assert!(
                t0.elapsed() < Duration::from_secs(30),
                "no frame {i}: {}",
                why(&e)
            );
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(len, 8 * 4 * 8, "frame {i}: the first's size");
        let (kept, clipped) = (srgb_encode(4.0), 1.0);
        for (n, p) in px.as_chunks::<8>().0.iter().enumerate() {
            for c in 0..3 {
                let v = half_to_f32(u16::from_le_bytes([p[2 * c], p[2 * c + 1]]));
                assert!(
                    (v - kept).abs() < 2e-3 || (v - clipped).abs() < 2e-3,
                    "frame {i} pixel {n}.{c}: {v}"
                );
            }
        }
    }
}
