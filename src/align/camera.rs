//! The camera's frames for alignment: FFmpeg opens the camera as a camera
//! cue would (`media::camera::input_args`) and hands over grey frames at
//! the size asked for (or colour ones, `rgb24`, for the brightness and
//! colour match: their luma worked out here, `Frame::from_rgb`); a thread keeps the latest, numbered, and another
//! keeps FFmpeg's last line of complaint for the error the window shows.
//! Closed (and FFmpeg ended, waited for a few seconds at most, on a thread)
//! when dropped.

use super::Frame;
use super::capture::Camera;
use crate::media::camera::{Platform, input_args};
use crate::media::ffmpeg::Ffmpeg;
use crate::show::CaptureFormat;
use std::io::Read;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What the reading thread shares.
#[derive(Default)]
struct Shared {
    latest: Option<(u64, Frame)>,
    /// Why it stopped, if it did.
    error: Option<String>,
    /// FFmpeg's last line on its error output.
    said: Option<String>,
}

/// How long an ended FFmpeg is waited for (on a thread) before it is left
/// to `reaper`.
const END_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Kill `child` and wait for it on a thread, for `END_WAIT` at most.
fn end(mut child: Child) {
    let _ = child.kill();
    let _ = std::thread::Builder::new()
        .name("align-camera-end".into())
        .spawn(move || {
            let limit = std::time::Instant::now() + END_WAIT;
            while std::time::Instant::now() < limit {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            log::warn!("align: the camera's FFmpeg didn't end in time; left to the reaper");
        });
}

/// An open camera.
pub struct CameraFeed {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl CameraFeed {
    /// Open `device` at `size` and `fps` (as a camera cue names devices), in
    /// colour when `colour`.
    pub fn open(
        ff: &Ffmpeg,
        device: &str,
        size: (u32, u32),
        fps: u32,
        colour: bool,
    ) -> Result<CameraFeed, String> {
        let input = input_args(
            Platform::current(),
            device,
            size.0,
            size.1,
            fps,
            CaptureFormat::default(),
            "",
        );
        if input.is_empty() {
            return Err("Choose a camera first.".into());
        }
        let mut cmd = ff.command();
        cmd.args(&input);
        cmd.args([
            "-an",
            "-vf",
            &format!("scale={}:{}", size.0, size.1),
            "-pix_fmt",
            if colour { "rgb24" } else { "gray" },
            "-f",
            "rawvideo",
            "-",
        ]);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("The camera couldn't be opened: {e}"))?;
        crate::reaper::watch(&child);
        let (Some(mut out), err) = (child.stdout.take(), child.stderr.take()) else {
            end(child);
            return Err("The camera gave nothing to read.".into());
        };
        let shared = Arc::new(Mutex::new(Shared::default()));
        // FFmpeg's complaints: the last line kept (and the pipe drained).
        if let Some(err) = err {
            let s = shared.clone();
            let _ = std::thread::Builder::new()
                .name("align-camera-said".into())
                .spawn(move || {
                    use std::io::BufRead;
                    for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                        let line = line.trim().to_string();
                        if !line.is_empty()
                            && let Ok(mut g) = s.lock()
                        {
                            g.said = Some(line);
                        }
                    }
                });
        }
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(Some(child)));
        let (s, st) = (shared.clone(), stop.clone());
        let spawned = std::thread::Builder::new()
            .name("align-camera".into())
            .spawn(move || {
                let said = s.clone();
                let _said = crate::crash::OnPanic(move || {
                    if let Ok(mut g) = said.lock() {
                        g.error = Some("The camera's reader stopped unexpectedly.".into());
                    }
                });
                let len = (size.0 * size.1) as usize * if colour { 3 } else { 1 };
                let mut n = 0u64;
                loop {
                    let mut buf = vec![0u8; len];
                    if let Err(e) = out.read_exact(&mut buf) {
                        if !st.load(Ordering::Relaxed)
                            && let Ok(mut g) = s.lock()
                        {
                            g.error = Some(format!("The camera stopped sending pictures ({e})."));
                        }
                        break;
                    }
                    if st.load(Ordering::Relaxed) {
                        break;
                    }
                    n += 1;
                    if let Ok(mut g) = s.lock() {
                        let frame = if colour {
                            Frame::from_rgb(size.0, size.1, buf)
                        } else {
                            Frame::new(size.0, size.1, buf)
                        };
                        g.latest = Some((n, frame));
                    }
                }
            });
        if let Err(e) = spawned {
            if let Ok(mut c) = child.lock()
                && let Some(c) = c.take()
            {
                end(c);
            }
            return Err(format!("The camera's reader couldn't start: {e}"));
        }
        Ok(CameraFeed {
            shared,
            stop,
            child,
        })
    }

    /// Why the camera stopped, if it did, with FFmpeg's last word on it.
    pub fn error(&self) -> Option<String> {
        let g = self.shared.lock().ok()?;
        let e = g.error.clone()?;
        Some(match &g.said {
            Some(s) => format!("{e} FFmpeg said: {s}"),
            None => e,
        })
    }
}

impl Camera for CameraFeed {
    fn latest(&self) -> Option<(u64, Frame)> {
        self.shared.lock().ok()?.latest.clone()
    }
}

impl Drop for CameraFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut c) = self.child.lock()
            && let Some(child) = c.take()
        {
            end(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// FFmpeg's test pattern stands in for a camera: frames arrive,
    /// numbered, at the size asked for, and dropping it ends FFmpeg.
    #[test]
    fn frames_arrive_from_the_test_pattern_camera() {
        let Some(ff) = Ffmpeg::locate() else {
            assert!(
                std::env::var("NEWQ_REQUIRE_MEDIA").is_err(),
                "ffmpeg is required (NEWQ_REQUIRE_MEDIA)"
            );
            return;
        };
        let feed = CameraFeed::open(&ff, crate::show::TEST_PATTERN_DEVICE, (160, 90), 30, false)
            .expect("opens");
        let limit = Instant::now() + Duration::from_secs(20);
        let mut seen = Vec::new();
        while seen.len() < 3 && Instant::now() < limit {
            if let Some((n, f)) = feed.latest()
                && seen.last() != Some(&n)
            {
                assert_eq!((f.width, f.height, f.luma.len()), (160, 90, 160 * 90));
                assert!(f.rgb.is_none());
                seen.push(n);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            seen.len() >= 3,
            "frames: {seen:?}, error {:?}",
            feed.error()
        );
        assert!(seen.windows(2).all(|w| w[1] > w[0]));
        drop(feed);
        // In colour (the brightness and colour match): the test pattern's
        // bars are coloured, and the luma is worked out from them.
        let feed = CameraFeed::open(&ff, crate::show::TEST_PATTERN_DEVICE, (160, 90), 30, true)
            .expect("opens");
        let limit = Instant::now() + Duration::from_secs(20);
        let mut frame = None;
        while frame.is_none() && Instant::now() < limit {
            frame = feed.latest().map(|(_, f)| f);
            std::thread::sleep(Duration::from_millis(10));
        }
        let f = frame.unwrap_or_else(|| panic!("no colour frame: {:?}", feed.error()));
        let rgb = f.rgb.clone().expect("in colour");
        assert_eq!(rgb.len(), 160 * 90 * 3);
        assert!(
            rgb.as_chunks::<3>()
                .0
                .iter()
                .any(|p| p[0].abs_diff(p[2]) > 60),
            "no colour in the test pattern"
        );
        for (i, p) in rgb.as_chunks::<3>().0.iter().enumerate().step_by(97) {
            assert_eq!(f.luma[i], crate::align::luma_of(p[0], p[1], p[2]));
        }
    }

    /// A camera that isn't there: the error says so with FFmpeg's own last
    /// line (Linux: a missing video device).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_camera_says_why_in_ffmpegs_words() {
        let Some(ff) = Ffmpeg::locate() else {
            assert!(
                std::env::var("NEWQ_REQUIRE_MEDIA").is_err(),
                "ffmpeg is required (NEWQ_REQUIRE_MEDIA)"
            );
            return;
        };
        let feed =
            CameraFeed::open(&ff, "/dev/video-not-here", (160, 90), 30, false).expect("spawned");
        let limit = Instant::now() + Duration::from_secs(20);
        let mut error = None;
        while Instant::now() < limit {
            error = feed.error().filter(|e| e.contains("FFmpeg said"));
            if error.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let e =
            error.unwrap_or_else(|| format!("no error with FFmpeg's words: {:?}", feed.error()));
        assert!(
            e.contains("stopped sending") && e.contains("FFmpeg said: ") && !e.ends_with(": "),
            "{e}"
        );
    }
}
