//! A live source's sound, played with its picture (a camera cue's *Play its
//! sound*): where it comes from, and how it reaches its voice.
//!
//! A source that carries its sound with its picture (an NDI source, a
//! Blackmagic card's embedded sound, the test pattern's tone) sends it from
//! the same process that sends the picture: FFmpeg as a second output, the
//! NDI helper beside its frames. Both write stereo f32 at the sound card's
//! rate to a TCP socket on this computer that `listen` opens and a reader
//! thread drains into the voice (`audio::LiveIn`), never blocking the
//! writer: a picture is never held up by its sound. A camera whose sound
//! comes in on a sound card of its own (a USB capture device, a webcam's
//! microphone) is fed from that input (`audio::Voice::take_input`).
//!
//! Lip sync: the sound plays as soon as it arrives, kept to a short wait
//! (`audio::LIVE_HIGH`, dropping down to `LIVE_LOW` when more piles up), and
//! the picture shows the newest frame. A source whose clock runs fast drops
//! sound, one that runs slow leaves gaps; neither drifts. What the source's
//! own path adds to either (a capture card's buffer, the network) is not
//! corrected.

use super::audio::LiveIn;
use crate::media::camera;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// Where a camera cue's sound comes from, by its device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundFrom {
    /// With the picture (NDI, a Blackmagic card, the test pattern).
    WithPicture,
    /// An audio input of this computer (`CameraCue::sound_input`).
    Input,
    /// Nothing: a screen being captured has no sound here.
    None,
}

impl SoundFrom {
    pub fn of(device: &str) -> SoundFrom {
        if crate::ndi::source_of(device).is_some()
            || camera::decklink_name(device).is_some()
            || device == crate::show::TEST_PATTERN_DEVICE
        {
            SoundFrom::WithPicture
        } else if camera::screen_target(device).is_some() || device.is_empty() {
            SoundFrom::None
        } else {
            SoundFrom::Input
        }
    }
}

/// The test pattern's tone (Hz), as the "sound" of the test pattern camera.
pub const TEST_TONE: u32 = 440;

/// What a camera whose sound comes with its picture adds to FFmpeg's
/// inputs: the test pattern's tone as a second input; a Blackmagic card's
/// sound is in its own input.
pub fn extra_input(device: &str, rate: u32) -> Vec<String> {
    if device == crate::show::TEST_PATTERN_DEVICE {
        ["-re", "-f", "lavfi", "-i"]
            .map(String::from)
            .into_iter()
            .chain([format!("sine=frequency={TEST_TONE}:sample_rate={rate}")])
            .collect()
    } else {
        Vec::new()
    }
}

/// FFmpeg's second output: the sound of input `input` (0 the camera's own,
/// 1 the tone added by `extra_input`) as stereo f32 at `rate`, to `port` on
/// this computer. A source with no sound stream makes FFmpeg refuse the map,
/// so it is asked for only where there is one.
pub fn sound_output_args(input: usize, rate: u32, port: u16) -> Vec<String> {
    [
        "-map".to_string(),
        format!("{input}:a:0"),
        "-vn".into(),
        "-sn".into(),
        "-dn".into(),
        "-ac".into(),
        "2".into(),
        "-ar".into(),
        rate.to_string(),
        "-f".into(),
        "f32le".into(),
        format!("tcp://127.0.0.1:{port}"),
    ]
    .to_vec()
}

/// Which of FFmpeg's inputs carries the camera's sound.
pub fn sound_input_index(device: &str) -> usize {
    if device == crate::show::TEST_PATTERN_DEVICE {
        1
    } else {
        0
    }
}

/// The NDI helper's argument to send its sound to `port` at `rate`.
pub fn ndi_sound_arg(port: u16, rate: u32) -> String {
    format!("sound={port}@{rate}")
}

/// The port and rate from `ndi_sound_arg`.
pub fn parse_ndi_sound_arg(arg: &str) -> Option<(u16, u32)> {
    let (port, rate) = arg.strip_prefix("sound=")?.split_once('@')?;
    Some((port.parse().ok()?, rate.parse().ok().filter(|r| *r > 0)?))
}

/// A socket on this computer for the sound to be sent to, and its port.
pub fn listen() -> std::io::Result<(TcpListener, u16)> {
    let l = TcpListener::bind(("127.0.0.1", 0))?;
    let port = l.local_addr()?.port();
    Ok((l, port))
}

/// Take what is sent to `listener` (stereo f32, little-endian, at the
/// voice's rate) into `live`, on a thread of its own, until the sender
/// closes. It reads on after the voice is gone, so a sender (the FFmpeg that
/// also sends the picture) is never blocked by it. It waits for the sender
/// as long as the voice is there, however long the source takes to open:
/// given up on, FFmpeg's connection would be refused and the picture would
/// go with it.
pub fn spawn_reader(listener: TcpListener, mut live: LiveIn) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    std::thread::Builder::new()
        .name("live-sound".into())
        .spawn(move || {
            let _said = crate::crash::OnPanic(|| log::error!("the live sound reader stopped"));
            let Some(stream) = accept(&listener, &live) else {
                live.end();
                return;
            };
            read_into(stream, &mut live);
            live.end();
        })?;
    Ok(())
}

fn accept(listener: &TcpListener, live: &LiveIn) -> Option<TcpStream> {
    use std::io::ErrorKind;
    loop {
        match listener.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).ok()?;
                return Some(s);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::Interrupted | ErrorKind::ConnectionAborted
                ) =>
            {
                if live.is_stopped() {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                log::warn!("a camera's sound can't be taken in: {e}");
                return None;
            }
        }
    }
}

/// Read stereo f32 frames from `r` into `live` until it ends.
pub fn read_into(mut r: impl Read, live: &mut LiveIn) {
    let mut bytes = vec![0u8; 16 * 1024];
    let mut carry: Vec<u8> = Vec::with_capacity(8);
    loop {
        let n = match r.read(&mut bytes) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        carry.extend_from_slice(&bytes[..n]);
        let whole = carry.len() / 8 * 8;
        for f in carry[..whole].as_chunks::<8>().0 {
            let l = f32::from_le_bytes([f[0], f[1], f[2], f[3]]);
            let r = f32::from_le_bytes([f[4], f[5], f[6], f[7]]);
            live.push(l, r);
        }
        carry.drain(..whole);
    }
}

/// Stereo at one rate to stereo at another, linearly: for the NDI helper,
/// whose source sends at its own rate (and planar, as many channels as it
/// has).
pub struct Resampler {
    /// Input frames per output frame.
    step: f64,
    prev: [f32; 2],
    seen: u64,
    pos: f64,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Resampler {
        Resampler {
            step: f64::from(in_rate.max(1)) / f64::from(out_rate.max(1)),
            prev: [0.0; 2],
            seen: 0,
            pos: 0.0,
        }
    }
    /// The input's rate changed (a source switched): start afresh at it.
    pub fn rate_is(&mut self, in_rate: u32, out_rate: u32) {
        let step = f64::from(in_rate.max(1)) / f64::from(out_rate.max(1));
        if (step - self.step).abs() > 1e-12 {
            *self = Resampler::new(in_rate, out_rate);
        }
    }
    /// One input frame in; the output frames that now lie before it to `out`.
    pub fn feed(&mut self, cur: [f32; 2], out: &mut impl FnMut([f32; 2])) {
        if self.seen == 0 {
            out(cur);
            self.pos = self.step;
        } else {
            let base = (self.seen - 1) as f64;
            while self.pos <= self.seen as f64 {
                let t = (self.pos - base) as f32;
                out([
                    self.prev[0] + (cur[0] - self.prev[0]) * t,
                    self.prev[1] + (cur[1] - self.prev[1]) * t,
                ]);
                self.pos += self.step;
            }
        }
        self.seen += 1;
        self.prev = cur;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_a_cameras_sound_comes_from_follows_its_device() {
        assert_eq!(SoundFrom::of("ndi:STUDIO (OBS)"), SoundFrom::WithPicture);
        assert_eq!(
            SoundFrom::of("decklink:DeckLink Mini Recorder"),
            SoundFrom::WithPicture
        );
        assert_eq!(
            SoundFrom::of(crate::show::TEST_PATTERN_DEVICE),
            SoundFrom::WithPicture
        );
        assert_eq!(SoundFrom::of("/dev/video0"), SoundFrom::Input);
        assert_eq!(SoundFrom::of("FaceTime HD Camera"), SoundFrom::Input);
        assert_eq!(SoundFrom::of(camera::SCREEN_DESKTOP), SoundFrom::None);
        assert_eq!(SoundFrom::of(""), SoundFrom::None);
    }

    #[test]
    fn the_sound_goes_out_of_ffmpeg_as_stereo_floats_to_this_computer() {
        let a = sound_output_args(1, 48_000, 5000);
        assert_eq!(
            a.join(" "),
            "-map 1:a:0 -vn -sn -dn -ac 2 -ar 48000 -f f32le tcp://127.0.0.1:5000"
        );
        let tone = extra_input(crate::show::TEST_PATTERN_DEVICE, 44_100);
        assert_eq!(tone.last().unwrap(), "sine=frequency=440:sample_rate=44100");
        assert!(extra_input("decklink:Card", 48_000).is_empty());
        assert_eq!(sound_input_index("decklink:Card"), 0);
        assert_eq!(
            parse_ndi_sound_arg(&ndi_sound_arg(5960, 48_000)),
            Some((5960, 48_000))
        );
        assert_eq!(parse_ndi_sound_arg("sound=x@1"), None);
        assert_eq!(parse_ndi_sound_arg("deint=on"), None);
    }

    /// A read interrupted by a signal is tried again, not taken as the end.
    #[test]
    fn an_interrupted_read_goes_on() {
        struct Hiccup(u8);
        impl Read for Hiccup {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 => Err(std::io::ErrorKind::Interrupted.into()),
                    2 => {
                        b[..4].copy_from_slice(&0.5f32.to_le_bytes());
                        b[4..8].copy_from_slice(&(-0.5f32).to_le_bytes());
                        Ok(8)
                    }
                    _ => Ok(0),
                }
            }
        }
        let (out, _mix) = crate::media::audio::AudioOut::with_manual_device();
        let (voice, mut live, _) = out
            .spawn_live_voice(1.0, (None, 0), &[], None, None)
            .unwrap();
        voice.set_paused(false);
        read_into(Hiccup(0), &mut live);
        assert_eq!(live.waiting(), 1, "the frame after the interruption");
    }

    /// The reader waits for its sender as long as the voice is there (a
    /// source can take a long while to open), and stops waiting once it goes.
    #[test]
    fn the_reader_waits_for_its_sender_while_the_voice_is_there() {
        let (out, _mix) = crate::media::audio::AudioOut::with_manual_device();
        let (voice, live, _) = out
            .spawn_live_voice(1.0, (None, 0), &[], None, None)
            .unwrap();
        voice.set_paused(false);
        let (listener, port) = listen().unwrap();
        listener.set_nonblocking(true).unwrap();
        let waiter = std::thread::spawn(move || accept(&listener, &live).is_some());
        // Late, but taken.
        std::thread::sleep(Duration::from_millis(200));
        let _s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert!(waiter.join().unwrap());
        // No sender, and the voice goes: the wait ends.
        let (voice2, live2, _) = out
            .spawn_live_voice(1.0, (None, 0), &[], None, None)
            .unwrap();
        let (listener2, _) = listen().unwrap();
        listener2.set_nonblocking(true).unwrap();
        let waiter = std::thread::spawn(move || accept(&listener2, &live2).is_some());
        drop(voice2);
        assert!(!waiter.join().unwrap());
        drop(voice);
    }

    #[test]
    fn resampling_gives_the_right_number_of_frames_and_keeps_a_level() {
        let mut r = Resampler::new(48_000, 44_100);
        let mut n = 0;
        for _ in 0..48_000 {
            r.feed([0.5, -0.5], &mut |f| {
                assert_eq!(f, [0.5, -0.5]);
                n += 1;
            });
        }
        assert!((44_099..=44_101).contains(&n), "{n}");
    }
}
