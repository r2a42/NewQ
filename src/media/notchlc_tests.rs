//! NotchLC with real FFmpeg, on films written by `notchlc_test_encoder`
//! (FFmpeg can't write NotchLC; no file from Notch was tried): FFmpeg reads
//! them as written, NewQ probes and names them, and NewQ's decode (8 and
//! 16 bits) is FFmpeg's own picture of them.

use super::ffmpeg::{ColorMatrix, Ffmpeg, coding_words};
use super::notchlc_test_encoder::{Packing, Picture, film};
use super::playback::Playback;
use super::video::VideoPlayer;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// FFmpeg with a NotchLC decoder, or None (the test skips) unless
/// `NEWQ_REQUIRE_MEDIA` is set.
pub(crate) fn ffmpeg_with_notchlc() -> Option<Ffmpeg> {
    let required = std::env::var_os("NEWQ_REQUIRE_MEDIA").is_some();
    let Some(ff) = Ffmpeg::locate() else {
        assert!(
            !required,
            "NEWQ_REQUIRE_MEDIA is set but FFmpeg wasn't found"
        );
        return None;
    };
    let listed = ff
        .command()
        .args(["-hide_banner", "-loglevel", "error", "-decoders"])
        .output()
        .expect("ffmpeg runs");
    let has = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some("notchlc"));
    assert!(
        has || !required,
        "NEWQ_REQUIRE_MEDIA is set but this FFmpeg has no NotchLC decoder"
    );
    has.then_some(ff)
}

/// A folder of the test's own, removed when it goes.
pub(crate) struct Folder(PathBuf);

impl std::ops::Deref for Folder {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn folder(name: &str) -> Folder {
    let n = format!("{:?}", std::thread::current().id()).replace(['(', ')'], "");
    let d = std::env::temp_dir().join(format!("newq_notchlc_{name}_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Folder(d)
}

/// 64 × `height`: luma a ramp of one code a pixel from 1000 (each row of 4 × 4
/// blocks 70 codes on: a block spans 3 codes, written exactly), chroma a colour a 16 × 16 block, alpha (when asked) opaque, clear
/// and 0x88 in bands of 4 × 4 blocks.
fn test_picture(alpha: bool, height: u32) -> Picture {
    let chroma = |bx: u32, by: u32| {
        const C: [u8; 6] = [0x88, 0x44, 0xCC, 0x77, 0x22, 0xEE];
        (
            C[((bx + by) % 6) as usize],
            C[((bx * 2 + by + 3) % 6) as usize],
        )
    };
    let a = |bx: u32, _by: u32| -> u8 {
        match bx % 4 {
            0 | 1 => 255,
            2 => 0,
            _ => 0x88,
        }
    };
    Picture::new(
        (64, height),
        |x, y| (1000 + x + 70 * (y / 4 % 40)) as u16,
        chroma,
        alpha.then_some(&a as &dyn Fn(u32, u32) -> u8),
    )
}

/// The first frame of `file` as FFmpeg decodes it, in `pix_fmt`.
fn decoded(ff: &Ffmpeg, file: &Path, pix_fmt: &str) -> Vec<u8> {
    decoded_through(ff, file, "null", pix_fmt)
}

/// The first frame of `file` through the filter `vf`, in `pix_fmt`.
pub(crate) fn decoded_through(ff: &Ffmpeg, file: &Path, vf: &str, pix_fmt: &str) -> Vec<u8> {
    let out = ff
        .command()
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(file)
        .args(["-vf", vf])
        .args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            pix_fmt,
            "pipe:1",
        ])
        .output()
        .expect("ffmpeg runs");
    assert!(
        out.status.success(),
        "FFmpeg couldn't decode {}: {}",
        file.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn samples16(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect()
}

/// FFmpeg reads the test writer's frames as written, LZ4-packed and
/// stored, opaque and with alpha: luma (12 bits) and chroma exactly, alpha
/// 0 and 4095 exactly and a value between within the two readings FFmpeg
/// has had (`alpha_range`: 15 codes apart at most), and an opaque frame's
/// alpha all 4095. Luma whose 4 × 4 block spans more than 3 codes is
/// written with 4 bits a sample: FFmpeg gives the level written
/// (`luma_read`).
#[test]
fn ffmpeg_reads_the_test_writers_notchlc_as_written() {
    let Some(ff) = ffmpeg_with_notchlc() else {
        return;
    };
    let dir = folder("read");
    // Besides the test picture (2 bits a luma sample, exact), one whose
    // 4 × 4 blocks span far more than 3 codes (4 bits a sample).
    let wide = Picture::new(
        (64, 32),
        |x, y| ((x * 37 + y * 101) % 4096) as u16,
        |_, _| (0x88, 0x88),
        None,
    );
    let pictures = [
        ("plain", test_picture(false, 32)),
        ("alpha", test_picture(true, 32)),
        ("wide", wide),
    ];
    for packing in [Packing::Lz4, Packing::Stored] {
        for (what, p) in &pictures {
            let file = dir.join(format!("{packing:?}_{what}.mov"));
            film(&file, p, packing, 25, 3);
            let s = samples16(&decoded(&ff, &file, "yuva444p12le"));
            let (w, h) = (p.width, p.height);
            let n = (w * h) as usize;
            assert_eq!(s.len(), 4 * n, "{packing:?} {what}");
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) as usize;
                    let at = format!("{packing:?}, {what}, at ({x}, {y})");
                    assert_eq!(s[i], p.luma_read(x, y), "luma {at}");
                    // (Within a 30th of its block's span of what was asked.)
                    assert!(p.luma_read(x, y).abs_diff(p.luma_at(x, y)) <= 4095 / 30 + 1);
                    assert_eq!((s[n + i], s[2 * n + i]), p.chroma_at(x, y), "chroma {at}");
                    let (lo, hi) = p.alpha_range(x, y);
                    assert!(
                        (lo..=hi).contains(&s[3 * n + i]),
                        "alpha {} not within {lo}..={hi} {at}",
                        s[3 * n + i]
                    );
                }
            }
        }
    }
}

/// NewQ's probe of a NotchLC film: the codec, 12 bits, transparency (every
/// NotchLC frame has an alpha plane), BT.601 (FFmpeg's own picture of it),
/// its size, rate and length, and its words.
#[test]
fn newq_probes_a_notchlc_film_and_names_it() {
    let Some(ff) = ffmpeg_with_notchlc() else {
        return;
    };
    let dir = folder("probe");
    for alpha in [false, true] {
        let file = dir.join(format!("film_{alpha}.mov"));
        film(&file, &test_picture(alpha, 32), Packing::Lz4, 25, 10);
        let info = ff.probe(&file).expect("probe");
        let v = info.video.as_ref().expect("a picture");
        assert_eq!(v.codec, "notchlc");
        assert_eq!((v.width, v.height, v.coded), (64, 32, (64, 32)));
        assert_eq!(v.bits, 12);
        assert!(v.has_alpha, "NotchLC always decodes with an alpha plane");
        assert_eq!(v.matrix, ColorMatrix::Bt601);
        assert!((v.fps - 25.0).abs() < 1e-6, "{}", v.fps);
        let d = info.duration.expect("a length");
        assert!((d - 0.4).abs() < 0.01, "{d}");
        assert!(!info.has_audio && !info.is_still);
        assert_eq!(coding_words(v, true), "NotchLC · 12-bit");
    }
}

/// Wait for `p`'s first frame (a condition; an error fails at once).
pub(crate) fn first_frame(p: &mut VideoPlayer) {
    let t0 = Instant::now();
    while !p.ready() {
        assert!(p.error().is_none(), "{:?}", p.error());
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "no frame from FFmpeg"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    p.update(0.0);
}

/// FFmpeg's conversion of a NotchLC frame as BT.601 full range, the
/// reference NewQ's decode is held to (said, not FFmpeg's default for a
/// `gbr`-tagged frame, which is a fallback that could move: it agrees on
/// 6.1 and 9.0.2).
pub(crate) const BT601: &str = "scale=in_color_matrix=bt601:out_range=pc";

/// The picture of a written pixel by the sums: full-range BT.601 of its
/// 12-bit Y, U and V, as numbers of 1 (R, G, B).
fn bt601(p: &Picture, x: u32, y: u32) -> [f64; 3] {
    let l = f64::from(p.luma_at(x, y)) / 4095.0;
    let (u, v) = p.chroma_at(x, y);
    let (pb, pr) = (
        (f64::from(u) - 2048.0) / 4095.0,
        (f64::from(v) - 2048.0) / 4095.0,
    );
    [
        l + 1.402 * pr,
        l - 0.344_136 * pb - 0.714_136 * pr,
        l + 1.772 * pb,
    ]
    .map(|c| c.clamp(0.0, 1.0))
}

/// NewQ's decode of a NotchLC film: RGBA (every NotchLC film is, for its
/// alpha plane), BT.601 whatever its size, at 8 bits (`rgba`) and for a
/// 16-bit display at 16 (`rgba64le`, keeping the 12 bits). Held to the sums
/// of BT.601 (within 2 levels: FFmpeg's full-range conversion is that
/// near; BT.709 would be 13 off here) and to FFmpeg's BT.601 conversion
/// (within a level at 8 bits, 16 of 65535 at 16).
#[test]
fn newqs_picture_of_a_notchlc_film_is_bt601() {
    let Some(ff) = ffmpeg_with_notchlc() else {
        return;
    };
    let dir = folder("picture");
    // 720 high: a film's matrix by its size would be BT.709, NotchLC's is
    // FFmpeg's BT.601 whatever its size.
    let p = test_picture(true, 720);
    let file = dir.join("film.mov");
    film(&file, &p, Packing::Lz4, 25, 3);
    let info = ff.probe(&file).unwrap();
    let vi = info.video.unwrap();
    let size = (p.width, p.height);
    for deep in [false, true] {
        let mut player = VideoPlayer::spawn_decoding(
            &ff,
            &file,
            &vi,
            0.0,
            Playback::Once { duration: None },
            size,
            1.0,
            None,
            false,
            deep,
        )
        .expect("spawn");
        first_frame(&mut player);
        assert!(player.rgba, "NotchLC is decoded as RGBA");
        assert_eq!(player.deep, deep, "16 bits only for a 16-bit display");
        let ours = player.current().expect("a frame").data.clone();
        let theirs = decoded_through(&ff, &file, BT601, if deep { "rgba64le" } else { "rgba" });
        assert_eq!(ours.len(), theirs.len());
        assert_eq!(
            ours.len(),
            (size.0 * size.1 * if deep { 8 } else { 4 }) as usize
        );
        // By the sums.
        let (w, h) = size;
        let level = |i: usize| -> f64 {
            if deep {
                f64::from(u16::from_le_bytes([ours[2 * i], ours[2 * i + 1]])) / 65535.0
            } else {
                f64::from(ours[i]) / 255.0
            }
        };
        let mut worst = 0.0f64;
        for y in (0..h).step_by(7) {
            for x in 0..w {
                let want = bt601(&p, x, y);
                for (ch, want) in want.iter().enumerate() {
                    let got = level(((y * w + x) * 4) as usize + ch);
                    worst = worst.max((got - want).abs());
                }
            }
        }
        assert!(
            worst <= 2.0 / 255.0,
            "deep {deep}: {:.2} levels off BT.601's sums",
            worst * 255.0
        );
        if deep {
            let (a, b) = (samples16(&ours), samples16(&theirs));
            let worst = a.iter().zip(&b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
            assert!(worst <= 16, "16-bit: {worst} of 65535 off FFmpeg's BT.601");
            // The 12 bits are there: neighbouring luma codes (one a pixel)
            // come out as different values.
            let distinct: std::collections::BTreeSet<u16> =
                a.chunks(4).take(size.0 as usize).map(|px| px[1]).collect();
            assert!(
                distinct.len() >= 60,
                "{} greens in 64 codes",
                distinct.len()
            );
        } else {
            let worst = ours
                .iter()
                .zip(&theirs)
                .map(|(x, y)| x.abs_diff(*y))
                .max()
                .unwrap();
            assert!(worst <= 1, "8-bit: {worst} levels off FFmpeg's BT.601");
        }
    }
}
