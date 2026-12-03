//! LTC in: one channel of an audio input read as timecode. The input's
//! callback only copies that channel's samples into a ring (no allocation,
//! no lock: a full ring drops what doesn't fit); a thread of its own takes
//! them out, decodes them (`ltc::Decoder`) and sends each frame read as
//! `Command::Ltc` to the remote's channel, as MIDI Time Code arrives, so the
//! triggers, the status line and timelines that follow timecode read it the
//! same way. Opened by the app only on a computer that reads timecode (not a
//! follower of a show network) and only while the show follows LTC.

use super::audio::{ends_stream, find_input_device, pick_input_config};
use crate::ltc::Decoder;
use crate::remote::Command;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// A wake for the main loop when timecode has come.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Reading LTC from an input. Dropping it closes the input and ends the thread.
pub struct LtcIn {
    /// The input stream (None in tests, which feed the ring themselves).
    _stream: Option<cpal::Stream>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// The input was lost, or the thread ended: said once.
    error: Arc<Mutex<Option<String>>>,
    /// What it reads, for the settings page: the device and the channel.
    pub device: String,
    pub channel: u16,
}

/// How long the ring holds (seconds): the thread takes from it every few
/// milliseconds, so this is only room for a stall.
const RING_SECONDS: usize = 1;

impl LtcIn {
    /// Read LTC from channel `channel` (from 0) of the input `device` (None:
    /// the system's default input).
    pub fn start(
        device: Option<&str>,
        channel: u16,
        tx: Sender<Command>,
        wake: Wake,
    ) -> Result<LtcIn> {
        let source = find_input_device(device)?;
        let supported = pick_input_config(&source)?;
        let format = supported.sample_format();
        let config = supported.config();
        let channels = usize::from(config.channels.max(1));
        if usize::from(channel) >= channels {
            return Err(anyhow!(
                "the input has {channels} channel{}; LTC is set to come in on channel {}",
                if channels == 1 { "" } else { "s" },
                channel + 1
            ));
        }
        let rate = config.sample_rate;
        let (producer, consumer) = rtrb::RingBuffer::new(rate as usize * RING_SECONDS);
        let error = Arc::new(Mutex::new(None));
        let stream = match format {
            cpal::SampleFormat::F32 => open::<f32>(&source, config, producer, channel, &error)?,
            cpal::SampleFormat::I16 => open::<i16>(&source, config, producer, channel, &error)?,
            cpal::SampleFormat::U16 => open::<u16>(&source, config, producer, channel, &error)?,
            cpal::SampleFormat::I32 => open::<i32>(&source, config, producer, channel, &error)?,
            other => return Err(anyhow!("unsupported sample format {other:?}")),
        };
        stream.play()?;
        let name = device.map_or_else(
            || {
                source
                    .description()
                    .map_or("the default input".to_string(), |d| d.to_string())
            },
            str::to_string,
        );
        log::info!(
            "LTC: reading channel {} of {name} at {rate} Hz",
            channel + 1
        );
        let mut me = LtcIn::reading(consumer, rate, tx, wake, error);
        me._stream = Some(stream);
        me.device = name;
        me.channel = channel;
        Ok(me)
    }

    /// The thread that decodes what comes into `consumer` at `rate`.
    fn reading(
        mut consumer: rtrb::Consumer<f32>,
        rate: u32,
        tx: Sender<Command>,
        wake: Wake,
        error: Arc<Mutex<Option<String>>>,
    ) -> LtcIn {
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, error2) = (stop.clone(), error.clone());
        let thread = std::thread::Builder::new()
            .name("ltc-in".into())
            .spawn(move || {
                let said = error2.clone();
                let _said = crate::crash::OnPanic(move || {
                    *said.lock() = Some("reading LTC failed (see the log)".into());
                });
                let mut decoder = Decoder::new(rate);
                let mut buf = vec![0.0f32; 4096];
                while !stop2.load(Ordering::Relaxed) {
                    let n = consumer.slots().min(buf.len());
                    if n == 0 {
                        std::thread::sleep(Duration::from_millis(4));
                        continue;
                    }
                    if let Ok(chunk) = consumer.read_chunk(n) {
                        let (a, b) = chunk.as_slices();
                        buf[..a.len()].copy_from_slice(a);
                        buf[a.len()..a.len() + b.len()].copy_from_slice(b);
                        chunk.commit_all();
                    }
                    let mut reads = Vec::new();
                    decoder.feed(&buf[..n], &mut |r| reads.push(r));
                    // How long ago each frame ended: the samples read since,
                    // and those still waiting in the ring behind them (the
                    // newest came with the input's last buffer, just now).
                    let newest = decoder.samples_seen() as f64 + consumer.slots() as f64;
                    let mut sent = false;
                    for r in reads {
                        let late = ((newest - r.end) / f64::from(rate.max(1))).max(0.0);
                        sent |= tx.send(Command::Ltc(r.now(), r.rate, r.drop, late)).is_ok();
                    }
                    if sent {
                        wake();
                    }
                }
            })
            .ok();
        LtcIn {
            _stream: None,
            stop,
            thread,
            error,
            device: String::new(),
            channel: 0,
        }
    }

    /// A problem it has had (the input was lost), once.
    pub fn take_error(&self) -> Option<String> {
        self.error.lock().take()
    }
}

impl Drop for LtcIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn open<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut producer: rtrb::Producer<f32>,
    channel: u16,
    error: &Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let channel = usize::from(channel);
    let error = error.clone();
    let stream = device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _| {
            // The audio thread: copy the one channel, nothing else.
            for frame in data.chunks_exact(channels) {
                if producer.is_full() {
                    break;
                }
                let _ = producer.push(<f32 as FromSample<T>>::from_sample_(frame[channel]));
            }
        },
        move |e| {
            log::error!("LTC input error: {e}");
            if ends_stream(e.kind()) {
                *error.lock() = Some(format!("The LTC input was lost: {e}"));
            }
        },
        None,
    )?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ltc::Encoder;
    use crate::timecode::{Rate, Timecode};

    #[test]
    fn what_comes_into_the_ring_reaches_the_remote_as_ltc() {
        let rate = 48_000;
        let (mut producer, consumer) = rtrb::RingBuffer::new(rate as usize);
        let (tx, rx) = crossbeam_channel::unbounded();
        let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let w = woken.clone();
        let reader = LtcIn::reading(
            consumer,
            rate,
            tx,
            Arc::new(move || {
                w.fetch_add(1, Ordering::Relaxed);
            }),
            Arc::new(Mutex::new(None)),
        );
        // Two seconds of 29.97 drop frame, as an audio callback would give it.
        let mut e = Encoder::new(Timecode::new(0, 9, 59, 0), Rate::Fps2997, true, rate);
        let mut block = vec![0.0f32; 480];
        for _ in 0..200 {
            e.fill(&mut block);
            for s in &block {
                while producer.push(*s).is_err() {
                    std::thread::yield_now();
                }
            }
        }
        // Wait for the frames (a condition, not a time).
        let mut got = Vec::new();
        while got.len() < 55 {
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(Command::Ltc(tc, r, drop, late)) => {
                    // At most what was fed in one go, and the ring's second.
                    assert!((0.0..=1.2).contains(&late), "{late}");
                    got.push((tc, r, drop))
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(woken.load(Ordering::Relaxed) > 0);
        for w in got.windows(2) {
            assert_eq!(w[1].0, w[0].0.later(1, Rate::Fps2997, true));
        }
        assert_eq!((got[54].1, got[54].2), (Rate::Fps2997, true));
        assert!(got.iter().any(|g| g.0 == Timecode::new(0, 10, 0, 0)));
        drop(reader);
    }
}
