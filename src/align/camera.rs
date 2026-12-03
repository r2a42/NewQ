//! The camera's frames for alignment: FFmpeg opens the camera as a camera
//! cue would (`media::camera::input_args`) and hands over grey frames at
//! the size asked for; a thread keeps the latest, numbered. Closed (and
//! FFmpeg ended) when dropped.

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
}

/// An open camera.
pub struct CameraFeed {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    pub size: (u32, u32),
}

impl CameraFeed {
    /// Open `device` at `size` and `fps` (as a camera cue names devices).
    pub fn open(
        ff: &Ffmpeg,
        device: &str,
        size: (u32, u32),
        fps: u32,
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
            "gray",
            "-f",
            "rawvideo",
            "-",
        ]);
        cmd.stderr(std::process::Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("The camera couldn't be opened: {e}"))?;
        crate::reaper::watch(&child);
        let mut out = child
            .stdout
            .take()
            .ok_or("The camera gave nothing to read.")?;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(Some(child)));
        let (s, st) = (shared.clone(), stop.clone());
        std::thread::Builder::new()
            .name("align-camera".into())
            .spawn(move || {
                let said = s.clone();
                let _said = crate::crash::OnPanic(move || {
                    if let Ok(mut g) = said.lock() {
                        g.error = Some("The camera's reader stopped unexpectedly.".into());
                    }
                });
                let len = (size.0 * size.1) as usize;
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
                        g.latest = Some((n, Frame::new(size.0, size.1, buf)));
                    }
                }
            })
            .map_err(|e| format!("The camera's reader couldn't start: {e}"))?;
        Ok(CameraFeed {
            shared,
            stop,
            child,
            size,
        })
    }

    /// Why the camera stopped, if it did.
    pub fn error(&self) -> Option<String> {
        self.shared.lock().ok()?.error.clone()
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
            && let Some(mut child) = c.take()
        {
            let _ = child.kill();
            // Reaped on a thread: never waited on here without a limit.
            let _ = std::thread::Builder::new()
                .name("align-camera-end".into())
                .spawn(move || {
                    let _ = child.wait();
                });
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
        let feed =
            CameraFeed::open(&ff, crate::show::TEST_PATTERN_DEVICE, (160, 90), 30).expect("opens");
        let limit = Instant::now() + Duration::from_secs(20);
        let mut seen = Vec::new();
        while seen.len() < 3 && Instant::now() < limit {
            if let Some((n, f)) = feed.latest()
                && seen.last() != Some(&n)
            {
                assert_eq!((f.width, f.height, f.luma.len()), (160, 90, 160 * 90));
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
    }
}
