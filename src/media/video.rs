//! Video decoding via an ffmpeg subprocess that writes raw YUV 4:2:0 frames to a pipe.

use super::ffmpeg::{ColorMatrix, Ffmpeg, VideoInfo};
use super::hap::{self, HapFormat};
use super::playback::{Children, PassFeed, Playback};
use super::slices::{Course, CourseFeed};
use crate::speed::SpeedPlan;
use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use parking_lot::Mutex;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether files are decoded by the graphics hardware where it can (a
/// setting of this computer, see `prefs`).
static HW_DECODE: AtomicBool = AtomicBool::new(false);

/// Whether the graphics device reads block-compressed textures, which Hap
/// needs (see `Gpu::new`); without, Hap is decoded to a picture like any other.
static BC_SUPPORTED: AtomicBool = AtomicBool::new(false);

pub fn set_bc_supported(on: bool) {
    BC_SUPPORTED.store(on, Ordering::Relaxed);
}

/// Whether a film is decoded at 10 bits (`yuv420p10le`, or `rgba64le` with
/// transparency): asked for (`deep`: a 16-bit display shows it and the card
/// reads 16-bit textures, `Engine::deep_outputs`) and its pixel format has
/// more than 8 bits. Hap is 8-bit and never comes here.
pub fn decodes_deep(info: &VideoInfo, deep: bool) -> bool {
    deep && info.bits > 8
}

/// Whether a file can be played as Hap frames sent to the card as they are:
/// it is Hap, its picture is a whole number of blocks and has no rotation or
/// odd pixel shape, and the card can read them.
pub fn plays_as_hap(info: &VideoInfo) -> bool {
    BC_SUPPORTED.load(Ordering::Relaxed)
        && std::env::var_os("NEWQ_NO_HAP").is_none()
        && info.codec == "hap"
        && info.coded.0.is_multiple_of(4)
        && info.coded.1.is_multiple_of(4)
        && (info.width, info.height) == info.coded
}

pub fn set_hw_decode(on: bool) {
    HW_DECODE.store(on, Ordering::Relaxed);
}

/// FFmpeg's input options for hardware decoding, if it is on. It falls back to
/// the processor for a file the hardware can't do.
fn hw_input_args(on: bool) -> &'static [&'static str] {
    if on { &["-hwaccel", "auto"] } else { &[] }
}

pub struct VideoFrame {
    /// Presentation time in seconds, relative to the cue's in point.
    pub pts: f64,
    /// A Hap frame: `data` is its texture, of this format, not a picture in the usual sense.
    pub hap: Option<HapFormat>,
    /// Planar Y, U, V (yuv420p), or for a picture with transparency RGBA;
    /// from a deep player (`VideoPlayer::deep`) two bytes a sample
    /// (yuv420p10le, rgba64le).
    pub data: Vec<u8>,
}

/// Frames buffered ahead of presentation. Each 1080p frame is ~3 MB.
const QUEUE_FRAMES: usize = 4;

/// Marks the reader thread as ended however it ends.
struct ReaderDone(Arc<AtomicBool>);

impl Drop for ReaderDone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// How a clip's frames kept up with its clock (`VideoPlayer::update`),
/// added up over every clip by the engine (`Engine::keeping`) for Test Mode's
/// ceiling part.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Keeping {
    /// Frames put on show.
    pub shown: u64,
    /// Frames passed over: the one after was due already when they came up
    /// (the main loop was late, or the frames came late all at once).
    pub dropped: u64,
    /// Looks at a clip that had a frame, and those that found its decoding
    /// behind: no newer frame had come, and the one shown was more than a
    /// frame late.
    pub looks: u64,
    pub behind: u64,
    /// The most a frame was late at a look, in seconds.
    pub worst_lag: f64,
}

impl Keeping {
    pub fn add(&mut self, k: Keeping) {
        self.shown += k.shown;
        self.dropped += k.dropped;
        self.looks += k.looks;
        self.behind += k.behind;
        self.worst_lag = self.worst_lag.max(k.worst_lag);
    }

    /// What changed since `earlier` (the worst lag is this one's own: see
    /// `Engine::restart_worst_lag`).
    pub fn since(&self, earlier: &Keeping) -> Keeping {
        Keeping {
            shown: self.shown.saturating_sub(earlier.shown),
            dropped: self.dropped.saturating_sub(earlier.dropped),
            looks: self.looks.saturating_sub(earlier.looks),
            behind: self.behind.saturating_sub(earlier.behind),
            worst_lag: self.worst_lag,
        }
    }
}

/// One look of `update`: `taken` frames came up (all but the last passed
/// over), the one shown is at `shown` (None: none yet), `newer` says a
/// newer frame has come (or the file is over), the clock is at `t` and a
/// frame lasts `period`. Behind: nothing newer, and the frame shown is more
/// than a frame later than it should be.
fn keeping(taken: u64, shown: Option<f64>, newer: bool, t: f64, period: f64) -> Keeping {
    let mut k = Keeping {
        shown: taken.min(1),
        dropped: taken.saturating_sub(1),
        ..Keeping::default()
    };
    if let Some(pts) = shown {
        k.looks = 1;
        if !newer {
            let lag = (t - pts - period).max(0.0);
            k.behind = u64::from(lag > period.max(0.02));
            k.worst_lag = lag;
        }
    }
    k
}

pub struct VideoPlayer {
    pub width: u32,
    pub height: u32,
    /// Frames are RGBA (the picture has transparency), not yuv420p.
    pub rgba: bool,
    /// Frames are 10 bits a sample in 16 (yuv420p10le, rgba64le): a film of
    /// more than 8 bits for a 16-bit display (`decodes_deep`).
    pub deep: bool,
    /// Frames are RGBA half floats (`Rgba16Float`, with `rgba` and `deep`):
    /// an EXR sequence's light for a 16-bit display (`media::linear`).
    pub float: bool,
    pub matrix: ColorMatrix,
    rx: Receiver<VideoFrame>,
    recycle: Sender<Vec<u8>>,
    children: Children,
    eof: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    current: Option<VideoFrame>,
    pending: Option<VideoFrame>,
    /// The time between the last two frames taken one after the other (a
    /// frame's length, for `update`'s measure of decoding behind).
    period: f64,
    /// Increments every time `current` changes, so renderers know when to re-upload.
    pub serial: u64,
    /// A camera: show the newest frame, whatever its time stamp says.
    live: bool,
    /// A camera held on the frame it shows (`set_frozen`).
    frozen: bool,
    /// Set by the reader thread as it ends (only tests look).
    #[cfg_attr(not(test), allow(dead_code))]
    reader_done: Arc<AtomicBool>,
    /// A live source's sound, played with it (`live_sound`): it goes when
    /// the picture does.
    sound: Option<Box<super::audio::Voice>>,
}

/// Compute an even-sized decode resolution no larger than the source, fitted
/// to `max` (so a 4K file playing on a 1080p output decodes at 1080p).
pub fn decode_size(src: (u32, u32), max: (u32, u32), cover: bool) -> (u32, u32) {
    let (w, h) = (src.0.max(2) as f64, src.1.max(2) as f64);
    let sx = max.0.max(2) as f64 / w;
    let sy = max.1.max(2) as f64 / h;
    let s = if cover { sx.max(sy) } else { sx.min(sy) }.min(1.0);
    let even = |v: f64| ((v.round() as u32) / 2 * 2).max(2);
    (even(w * s), even(h * s))
}

/// Read a file's frames (at `fps`, in the file's own time) and send the
/// cue's: the cue's frame `j` is at `j / fps` and shows the file's frame the
/// plan has got to by then, so a frame is held while the speed is low and
/// skipped while it is high. A loop's passes (`first_pass` and `per_pass`
/// frames each) are one run of frames, which the plan goes round and round.
/// Ends when the file does, or the passes are used up.
#[allow(clippy::too_many_arguments)]
fn read_at_speed(
    plan: &SpeedPlan,
    fps: f64,
    feed: &mut PassFeed,
    tx: &Sender<VideoFrame>,
    recycle: &Receiver<Vec<u8>>,
    frame_len: usize,
    first_pass: Option<u64>,
    per_pass: Option<u64>,
    convert: &mut Option<(Convert, Vec<u8>)>,
) {
    let mut current = vec![0u8; frame_len];
    // The file's frame that `current` holds (none yet), counting through the passes.
    let held: std::cell::Cell<Option<u64>> = std::cell::Cell::new(None);
    let mut limit = first_pass;
    let mut in_pass: u64 = 0;
    // The next frame of the file's run, false when there is none.
    let mut next_frame = |feed: &mut PassFeed, current: &mut Vec<u8>| -> bool {
        if limit.is_some_and(|l| in_pass >= l) {
            if !feed.advance() {
                return false;
            }
            in_pass = 0;
            limit = per_pass;
        }
        if limit.is_some_and(|l| in_pass * 2 >= l) {
            feed.prefetch();
        }
        if !read_frame(feed, current, convert) {
            // A pass that is cut short holds its last frame to its length; one
            // that gave nothing, or no pass at all, is the end.
            if in_pass == 0 || limit.is_none() {
                return false;
            }
        }
        in_pass += 1;
        held.set(Some(held.get().map_or(0, |h| h + 1)));
        true
    };
    let mut j: u64 = 0;
    loop {
        let t = j as f64 / fps;
        let want = (plan.media_after(t) * fps).round().max(0.0) as u64;
        loop {
            // (`held` is only changed by `next_frame`: look at it between calls.)
            if held.get().is_some_and(|h| h >= want) {
                break;
            }
            if !next_frame(feed, &mut current) {
                return;
            }
        }
        let mut buf = recycle.try_recv().unwrap_or_else(|_| vec![0u8; frame_len]);
        buf.resize(frame_len, 0);
        buf.copy_from_slice(&current);
        if tx
            .send(VideoFrame {
                pts: t,
                hap: None,
                data: buf,
            })
            .is_err()
        {
            return; // player dropped
        }
        j += 1;
    }
}

/// What follows a live input's `-i`: its picture as raw frames of `w` x `h`
/// on the pipe, each captured frame written once. Without `-fps_mode
/// passthrough` FFmpeg writes raw video at the constant rate the input claims
/// and fills the gaps with copies; a Mac's screen and many USB capture devices
/// claim a million frames a second (AVFoundation's "1000k tbr"), so every real
/// frame was followed by thousands of copies and the picture stood still on
/// the first.
///
/// `deinterlace` is FFmpeg's deinterlacing filter, put before the scaling
/// (None: the arguments are as they always were).
fn live_output_args(w: u32, h: u32, deinterlace: Option<&str>) -> Vec<String> {
    let first = deinterlace.map(|d| format!("{d},")).unwrap_or_default();
    [
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &format!("{first}scale={w}:{h}:flags=bicubic:out_range=tv,format=yuv420p"),
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "yuv420p",
        "pipe:1",
    ]
    .map(String::from)
    .to_vec()
}

/// A file's picture filters: deinterlaced first if asked (`deinterlace`,
/// FFmpeg's filter), its speed (`setpts`, empty at normal speed), then scaled
/// to `w` x `h` and put in the format the pipe carries (`tail`). Without
/// deinterlacing it is the chain it always was.
/// The deinterlacer asked for (on a reader thread: it runs FFmpeg once);
/// with none in this FFmpeg the picture plays as it is, and the log says so.
fn wanted_deinterlacer(ff: &Ffmpeg) -> Option<&'static str> {
    match ff.deinterlacer() {
        Ok(Some(d)) => Some(d),
        Ok(None) => {
            log::warn!(
                "this FFmpeg has neither bwdif nor yadif: an interlaced picture plays as it is"
            );
            None
        }
        Err(e) => {
            log::warn!("{e}: this picture plays as it is, interlaced");
            None
        }
    }
}

/// How a reader turns what FFmpeg writes into frames: an EXR sequence's
/// floats in the decoder's own format, `raw_len` bytes a frame, made RGBA
/// (`media::linear::convert`).
pub(crate) struct Convert {
    raw_len: usize,
    /// The frames are half floats (`VideoPlayer::float`).
    float: bool,
    f: ConvertFn,
}

/// What FFmpeg wrote (`raw_len` bytes) into a frame.
type ConvertFn = Box<dyn Fn(&[u8], &mut Vec<u8>) + Send>;

/// Read the next frame into `buf` (through `convert`, if there is one):
/// false at the end of the pass.
fn read_frame(
    feed: &mut PassFeed,
    buf: &mut Vec<u8>,
    convert: &mut Option<(Convert, Vec<u8>)>,
) -> bool {
    match convert {
        None => feed.stdout().read_exact(buf).is_ok(),
        Some((c, raw)) => {
            raw.resize(c.raw_len, 0);
            if feed.stdout().read_exact(raw).is_err() {
                return false;
            }
            (c.f)(raw, buf);
            true
        }
    }
}

fn file_filters(deinterlace: Option<&str>, setpts: &str, w: u32, h: u32, tail: &str) -> String {
    let first = deinterlace.map(|d| format!("{d},")).unwrap_or_default();
    format!("{first}{setpts}scale={w}:{h}:flags=bicubic:{tail}")
}

impl VideoPlayer {
    /// Start decoding `path` from `start`; `playback` says whether to play
    /// once or loop a slice.
    #[cfg(test)]
    pub fn spawn(
        ff: &Ffmpeg,
        path: &Path,
        info: &VideoInfo,
        start: f64,
        playback: Playback,
        size: (u32, u32),
    ) -> Result<VideoPlayer> {
        Self::spawn_at_rate(ff, path, info, start, playback, size, 1.0, None)
    }

    /// `spawn`, playing `rate` times as fast: the picture's time is the file's
    /// divided by `rate`, at the same frame rate (frames are dropped or
    /// repeated to keep it).
    ///
    /// With a `speed` plan the speed changes as the cue plays: the picture is
    /// decoded at its own speed and each frame of the cue shows the frame of
    /// the file the plan has got to (`rate` is then 1).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_at_rate(
        ff: &Ffmpeg,
        path: &Path,
        info: &VideoInfo,
        start: f64,
        playback: Playback,
        size: (u32, u32),
        rate: f64,
        speed: Option<SpeedPlan>,
    ) -> Result<VideoPlayer> {
        Self::spawn_decoding(
            ff, path, info, start, playback, size, rate, speed, false, false,
        )
    }

    /// `spawn_at_rate`, deinterlaced if `deinterlace` (FFmpeg's `bwdif`, or
    /// `yadif`; with neither it plays as it is). One picture a frame comes
    /// out, so the frame count, loops and the sound's clock are as without.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_decoding(
        ff: &Ffmpeg,
        path: &Path,
        info: &VideoInfo,
        start: f64,
        playback: Playback,
        size: (u32, u32),
        rate: f64,
        speed: Option<SpeedPlan>,
        deinterlace: bool,
        deep: bool,
    ) -> Result<VideoPlayer> {
        Self::spawn_decoding_sliced(
            ff,
            path,
            info,
            start,
            playback,
            size,
            rate,
            speed,
            deinterlace,
            deep,
            None,
        )
    }

    /// `spawn_decoding`, played along a course of slices from a course time
    /// (`media::slices`; `start` and `playback` are then not used) when given.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_decoding_sliced(
        ff: &Ffmpeg,
        path: &Path,
        info: &VideoInfo,
        start: f64,
        playback: Playback,
        size: (u32, u32),
        rate: f64,
        speed: Option<SpeedPlan>,
        deinterlace: bool,
        deep: bool,
        sliced: Option<(Arc<Course>, f64)>,
    ) -> Result<VideoPlayer> {
        let fps = info.fps;
        // A film of more than 8 bits for a 16-bit display: 10 bits a sample
        // (the compositor turns YUV to RGB on the card as for 8).
        let deep = decodes_deep(info, deep);
        // An EXR sequence: read in its decoder's own format at its own size
        // and made RGBA here (`media::linear`): half floats for a 16-bit
        // display, 8 bits clipped at white for any other.
        let linear = super::linear::is_linear(&info.codec, &info.pix_fmt)
            .then(|| super::linear::layout(&info.pix_fmt))
            .flatten();
        let (size, convert) = match linear {
            Some(layout) => {
                let native = info.coded;
                // Read whole, a frame at a time: refused in words when
                // larger than `MAX_PIXELS` (memory, not the display, would
                // bound it).
                if let Some(why) = super::linear::too_big(native) {
                    anyhow::bail!(why);
                }
                let out = super::linear::out_size(native, size);
                let depth = if deep {
                    ImageDepth::Float
                } else {
                    ImageDepth::Eight
                };
                let convert = Convert {
                    raw_len: layout.len(native),
                    float: deep,
                    f: Box::new(move |raw, buf| {
                        super::linear::convert(raw, &layout, native, out, depth, buf);
                    }),
                };
                (out, Some(convert))
            }
            None => (size, None),
        };
        let (w, h) = size;
        let (yuv, rgba) = if deep {
            ("yuv420p10le", "rgba64le")
        } else {
            ("yuv420p", "rgba")
        };
        // A picture with transparency is decoded to RGBA, with the matrix and
        // range its file says, since the compositor's yuv path has no alpha.
        // So is a deep image sequence: its stills are RGB of up to 16 bits,
        // kept whole (`Rgba16Unorm`) rather than made 10-bit 4:2:0.
        let alpha = info.has_alpha || (deep && info.sequence.is_some()) || convert.is_some();
        let matrix_name = match info.matrix {
            ColorMatrix::Bt601 => "bt601",
            ColorMatrix::Bt709 => "bt709",
            ColorMatrix::Bt2020 => "bt2020",
        };
        // An image sequence is given to FFmpeg's `image2` (`media::sequence`):
        // its stills are RGB, so the matrix they are made YUV with is said,
        // to be the one the compositor turns them back with.
        let sequence = info.sequence;
        let (scale_tail, pix_fmt) = if alpha {
            (
                format!("in_color_matrix={matrix_name}:out_range=pc,format={rgba}"),
                rgba,
            )
        } else if sequence.is_some() {
            (
                format!("out_color_matrix={matrix_name}:out_range=tv,format={yuv}"),
                yuv,
            )
        } else {
            (format!("out_range=tv,format={yuv}"), yuv)
        };
        let setpts = if (rate - 1.0).abs() < 1e-9 {
            String::new()
        } else {
            format!("setpts=PTS/{rate:.6},")
        };
        // One decoder: the file from where `input` says, as far as `limit` says.
        let command = Arc::new({
            let (ff, path) = (ff.clone(), path.to_path_buf());
            let path = match &sequence {
                Some(_) => super::sequence::ffmpeg_path(&path).map_err(|e| anyhow::anyhow!(e))?,
                None => path,
            };
            let linear = convert.is_some();
            move |input: Vec<String>, limit: Vec<String>| {
                let mut cmd = ff.command();
                if let Some(seq) = &sequence {
                    cmd.args(super::sequence::input_args(seq));
                }
                cmd.args(input);
                // (Stills are decoded on the processor: there is nothing for
                // a hardware video decoder in a PNG.)
                if sequence.is_none() {
                    cmd.args(hw_input_args(HW_DECODE.load(Ordering::Relaxed)));
                }
                cmd.arg("-i").arg(&path);
                cmd.args(limit);
                // (Asked of FFmpeg once, here on the reader thread.)
                let deint = if deinterlace {
                    wanted_deinterlacer(&ff)
                } else {
                    None
                };
                cmd.args(["-map", "0:v:0", "-an", "-sn", "-dn"]);
                if linear {
                    // No scale and no pixel format: FFmpeg's own would clip
                    // the floats (`media::linear`); only the rate is changed.
                    if let Some(f) = setpts.strip_suffix(',') {
                        cmd.args(["-vf", f]);
                    }
                } else {
                    cmd.args(["-vf", &file_filters(deint, &setpts, w, h, &scale_tail)]);
                }
                cmd.args([
                    "-fps_mode",
                    "cfr",
                    "-r",
                    &format!("{fps:.6}"),
                    "-f",
                    "rawvideo",
                ]);
                if !linear {
                    cmd.args(["-pix_fmt", pix_fmt]);
                }
                cmd.arg("pipe:1");
                cmd
            }
        });
        if let Some((course, from)) = sliced {
            let make = move |from: f64| command(super::slices::seek_args(from), Vec::new());
            return Self::start_course(
                course,
                from,
                make,
                fps,
                rate,
                info.matrix,
                size,
                alpha,
                deep || convert.as_ref().is_some_and(|c| c.float),
                speed,
                convert,
            );
        }
        let make = {
            // The first pass of a jump into a loop starts part way in.
            let calls = std::sync::atomic::AtomicUsize::new(0);
            move || {
                let first = calls.fetch_add(1, Ordering::Relaxed) == 0;
                if first {
                    command(
                        playback.first_input_args(start),
                        playback.first_limit_args_at(rate),
                    )
                } else {
                    command(playback.input_args(start), playback.limit_args_at(rate))
                }
            }
        };
        // Looping passes are cut to an exact frame count so the timeline
        // stays locked to the audio's, whatever the decoder delivers.
        let frames = |l: f64| (l / rate * fps).round().max(1.0) as u64;
        let per_pass = playback.pass_len().map(frames);
        let first_pass = playback.first_pass_len().map(frames);
        Self::start(
            make,
            playback.passes(),
            per_pass,
            first_pass,
            fps,
            info.matrix,
            size,
            false,
            alpha,
            deep || convert.as_ref().is_some_and(|c| c.float),
            speed,
            convert,
        )
    }

    /// Play a Hap file: FFmpeg only demuxes it and the frames, which are
    /// textures, go to the graphics card as they are (see `hap`). Its speed is
    /// in the times of the frames, so a `rate` or a keyframed `speed` costs
    /// nothing here; the player shows whichever frame is due. Loops and the
    /// in and out points are the same as for other video.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_hap(
        ff: &Ffmpeg,
        path: &Path,
        info: &VideoInfo,
        start: f64,
        playback: Playback,
        rate: f64,
        speed: Option<SpeedPlan>,
    ) -> Result<VideoPlayer> {
        Self::spawn_hap_sliced(ff, path, info, start, playback, rate, speed, None)
    }

    /// `spawn_hap`, played along a course of slices from a course time
    /// (`media::slices`) when given.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_hap_sliced(
        ff: &Ffmpeg,
        path: &Path,
        info: &VideoInfo,
        start: f64,
        playback: Playback,
        rate: f64,
        speed: Option<SpeedPlan>,
        sliced: Option<(Arc<Course>, f64)>,
    ) -> Result<VideoPlayer> {
        let (w, h) = info.coded;
        let fps = info.fps;
        let command = Arc::new({
            let (ff, path) = (ff.clone(), path.to_path_buf());
            move |input: Vec<String>, limit: Vec<String>| {
                let mut cmd = ff.command();
                cmd.args(input);
                cmd.arg("-i").arg(&path);
                cmd.args(limit);
                cmd.args([
                    "-map", "0:v:0", "-an", "-sn", "-dn", "-c:v", "copy", "-f", "rawvideo",
                    "pipe:1",
                ]);
                cmd
            }
        });
        let make = {
            let command = command.clone();
            let calls = std::sync::atomic::AtomicUsize::new(0);
            move || {
                let first = calls.fetch_add(1, Ordering::Relaxed) == 0;
                // The frames' own times are what is counted, so the limit is in the file's.
                if first {
                    command(
                        playback.first_input_args(start),
                        playback.first_limit_args_at(1.0),
                    )
                } else {
                    command(playback.input_args(start), playback.limit_args_at(1.0))
                }
            }
        };
        // Along a course: frames counted in the file's time (Hap's speed is in
        // the frames' times).
        let sliced = sliced.map(|(course, from)| {
            let make = move |from: f64| command(super::slices::seek_args(from), Vec::new());
            (course, from, make)
        });
        let children = Children::new();
        let error = Arc::new(Mutex::new(None));
        // Started by the reader thread (see `start`).
        let children2 = children.clone();
        let passes = playback.passes();
        let frames = |l: f64| (l * fps).round().max(1.0) as u64;
        let per_pass = playback.pass_len().map(frames);
        let first_pass = playback.first_pass_len().map(frames);
        let (tx, rx) = bounded::<VideoFrame>(QUEUE_FRAMES);
        let (recycle, recycle_rx) = unbounded::<Vec<u8>>();
        let eof = Arc::new(AtomicBool::new(false));
        let eof2 = eof.clone();
        let error2 = error.clone();
        let reader_done = Arc::new(AtomicBool::new(false));
        let reader_done2 = reader_done.clone();
        std::thread::Builder::new()
            .name("hap-reader".into())
            .spawn(move || {
                let _done = ReaderDone(reader_done2);
                let (said, over) = (error2.clone(), eof2.clone());
                let _said = crate::crash::OnPanic(move || {
                    *said.lock() = Some(super::audio::READER_PANICKED.into());
                    over.store(true, Ordering::Release);
                });
                let pts = |g: u64| match &speed {
                    Some(p) => p.time_after(g as f64 / fps),
                    None => g as f64 / (fps * rate),
                };
                if let Some((course, from, make)) = sliced {
                    let mut feed =
                        match CourseFeed::start(&children2, &error2, course, from, fps, make) {
                            Ok(feed) => feed,
                            Err(e) => {
                                *error2.lock() = Some(format!("{e:#}"));
                                eof2.store(true, Ordering::Release);
                                return;
                            }
                        };
                    let (mut packet, mut g) = (Vec::new(), 0u64);
                    let mut failed = None;
                    loop {
                        let step = feed.step(&mut |out| match hap::read_frame(out, &mut packet) {
                            Ok(Some(())) => true,
                            Ok(None) => false,
                            Err(e) => {
                                failed = Some(format!("{e:#}"));
                                false
                            }
                        });
                        match step {
                            super::slices::Step::End => break,
                            // (The last picture stays up.)
                            super::slices::Step::Held => {}
                            super::slices::Step::Read => {
                                let mut data = recycle_rx.try_recv().unwrap_or_default();
                                if let Ok(format) = hap::decode_frame(
                                    &packet,
                                    hap::texture_len_of(&packet, w, h),
                                    &mut data,
                                ) {
                                    let frame = VideoFrame {
                                        pts: pts(g),
                                        hap: Some(format),
                                        data,
                                    };
                                    if tx.send(frame).is_err() {
                                        return; // player dropped
                                    }
                                }
                            }
                        }
                        g += 1;
                    }
                    if let Some(e) = failed {
                        *error2.lock() = Some(e);
                    }
                    eof2.store(true, Ordering::Release);
                    return;
                }
                let mut feed = match PassFeed::start(&children2, passes, &error2, make) {
                    Ok(feed) => feed,
                    Err(e) => {
                        *error2.lock() = Some(format!("{e:#}"));
                        eof2.store(true, Ordering::Release);
                        return;
                    }
                };
                let (mut packet, mut bad) = (Vec::new(), 0u32);
                let (mut base, mut first) = (0u64, true);
                'passes: loop {
                    let mut n: u64 = 0;
                    let limit = if first { first_pass } else { per_pass };
                    first = false;
                    while limit.is_none_or(|p| n < p) {
                        if limit.is_some_and(|p| n * 2 >= p) {
                            feed.prefetch();
                        }
                        match hap::read_frame(feed.stdout(), &mut packet) {
                            Ok(Some(())) => {}
                            Ok(None) => break,
                            Err(e) => {
                                *error2.lock() = Some(format!("{e:#}"));
                                break;
                            }
                        }
                        let mut data = recycle_rx.try_recv().unwrap_or_default();
                        let format = match hap::decode_frame(
                            &packet,
                            hap::texture_len_of(&packet, w, h),
                            &mut data,
                        ) {
                            Ok(f) => f,
                            Err(e) => {
                                // A damaged frame is skipped; a stream of them is the end.
                                bad += 1;
                                if bad > 5 {
                                    *error2.lock() = Some(format!("{e:#}"));
                                    break 'passes;
                                }
                                n += 1;
                                continue;
                            }
                        };
                        bad = 0;
                        let frame = VideoFrame {
                            pts: pts(base + n),
                            hap: Some(format),
                            data,
                        };
                        if tx.send(frame).is_err() {
                            return; // player dropped
                        }
                        n += 1;
                    }
                    if n == 0 || !feed.advance() {
                        break;
                    }
                    base += limit.unwrap_or(n);
                }
                eof2.store(true, Ordering::Release);
            })?;
        Ok(VideoPlayer {
            width: w,
            height: h,
            rgba: false,
            deep: false,
            float: false,
            matrix: info.matrix,
            rx,
            recycle,
            children,
            eof,
            error,
            current: None,
            pending: None,
            period: 1.0 / 30.0,
            serial: 0,
            live: false,
            frozen: false,
            reader_done,
            sound: None,
        })
    }

    /// Open a camera with the given ffmpeg input options (see
    /// `camera::input_args`), delivering frames of `size`. Nothing waits for
    /// a slow viewer: the oldest frame is dropped to make room for a new one.
    ///
    /// `deinterlace` puts FFmpeg's deinterlacer before the scaling; `more`
    /// is added after the picture's output (the source's sound sent on as a
    /// second output, `live_sound`).
    pub fn spawn_live(
        ff: &Ffmpeg,
        input: Vec<String>,
        matrix: ColorMatrix,
        fps: u32,
        size: (u32, u32),
        deinterlace: bool,
        more: Vec<String>,
    ) -> Result<VideoPlayer> {
        anyhow::ensure!(!input.is_empty(), "no camera chosen");
        let (w, h) = size;
        let make = {
            let ff = ff.clone();
            move || {
                let mut cmd = ff.command();
                cmd.args(["-fflags", "nobuffer", "-flags", "low_delay"]);
                cmd.args(&input);
                let deint = if deinterlace {
                    wanted_deinterlacer(&ff)
                } else {
                    None
                };
                cmd.args(live_output_args(w, h, deint));
                cmd.args(&more);
                cmd
            }
        };
        Self::start(
            make,
            Some(1),
            None,
            None,
            f64::from(fps.max(1)),
            matrix,
            size,
            true,
            false,
            false,
            None,
            None,
        )
    }

    /// Take an NDI source as a live picture of `size`. NewQ's own helper
    /// program talks to NDI and writes yuv420p frames (see `ndi.rs`); `more`
    /// is added to its arguments (deinterlacing, where to send the sound).
    pub fn spawn_ndi(
        source: &str,
        matrix: ColorMatrix,
        fps: u32,
        size: (u32, u32),
        more: Vec<String>,
    ) -> Result<VideoPlayer> {
        let mut args: Vec<String> = [
            "--ndi-receive",
            source,
            &size.0.to_string(),
            &size.1.to_string(),
            if matrix == ColorMatrix::Bt601 {
                "601"
            } else {
                "709"
            },
        ]
        .map(String::from)
        .to_vec();
        args.extend(more);
        let make = move || {
            // `current_exe` can fail only if the program was removed under
            // us; then the start below fails with the reason.
            crate::ndi::helper(&args).unwrap_or_else(|_| std::process::Command::new("false"))
        };
        Self::start(
            make,
            Some(1),
            None,
            None,
            f64::from(fps.max(1)),
            matrix,
            size,
            true,
            false,
            false,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        make: impl Fn() -> std::process::Command + Send + 'static,
        passes: Option<u32>,
        per_pass: Option<u64>,
        first_pass: Option<u64>,
        fps: f64,
        matrix: ColorMatrix,
        size: (u32, u32),
        live: bool,
        rgba: bool,
        deep: bool,
        speed: Option<SpeedPlan>,
        convert: Option<Convert>,
    ) -> Result<VideoPlayer> {
        let (w, h) = size;
        let float = convert.as_ref().is_some_and(|c| c.float);
        let children = Children::new();
        let error = Arc::new(Mutex::new(None));
        // FFmpeg is started by the reader thread, not here: starting a process
        // can take seconds on a busy Mac, and this runs on the main loop, where
        // that is a freeze of every output.
        let (children2, error2) = (children.clone(), error.clone());

        let sample = if deep { 2 } else { 1 };
        let frame_len = sample
            * if rgba {
                (w * h * 4) as usize
            } else {
                (w * h + 2 * (w / 2) * (h / 2)) as usize
            };
        let (tx, rx) = bounded::<VideoFrame>(QUEUE_FRAMES);
        let (recycle, recycle_rx) = unbounded::<Vec<u8>>();
        let eof = Arc::new(AtomicBool::new(false));
        // Only a camera's reader takes frames back out of the queue (to drop
        // the oldest). A file's reader must not hold a receiver: it would keep
        // the channel open, and its blocked `send` could never fail once the
        // player is gone, so the thread and its frames would leak.
        let rx_reader = live.then(|| rx.clone());
        let recycle_back = recycle.clone();

        let eof2 = eof.clone();
        let reader_done = Arc::new(AtomicBool::new(false));
        let reader_done2 = reader_done.clone();
        std::thread::Builder::new()
            .name("video-reader".into())
            .spawn(move || {
                let _done = ReaderDone(reader_done2);
                let (said, over) = (error2.clone(), eof2.clone());
                let _said = crate::crash::OnPanic(move || {
                    *said.lock() = Some(super::audio::READER_PANICKED.into());
                    over.store(true, Ordering::Release);
                });
                let mut feed = match PassFeed::start(&children2, passes, &error2, make) {
                    Ok(feed) => feed,
                    Err(e) => {
                        *error2.lock() = Some(format!("{e:#}"));
                        eof2.store(true, Ordering::Release);
                        return;
                    }
                };
                let mut convert = convert.map(|c| (c, Vec::new()));
                if let Some(plan) = speed {
                    read_at_speed(
                        &plan,
                        fps,
                        &mut feed,
                        &tx,
                        &recycle_rx,
                        frame_len,
                        first_pass,
                        per_pass,
                        &mut convert,
                    );
                    eof2.store(true, Ordering::Release);
                    return;
                }
                let mut base: u64 = 0; // index of the current pass's first frame
                let mut first = true;
                loop {
                    let mut n: u64 = 0;
                    // The first pass of a jump into a loop is short.
                    let limit = if first { first_pass } else { per_pass };
                    first = false;
                    while limit.is_none_or(|p| n < p) {
                        if limit.is_some_and(|p| n * 2 >= p) {
                            feed.prefetch();
                        }
                        let mut buf = recycle_rx
                            .try_recv()
                            .unwrap_or_else(|_| vec![0u8; frame_len]);
                        buf.resize(frame_len, 0);
                        if !read_frame(&mut feed, &mut buf, &mut convert) {
                            break;
                        }
                        let frame = VideoFrame {
                            pts: (base + n) as f64 / fps,
                            hap: None,
                            data: buf,
                        };
                        if live {
                            // Newest wins: make room by dropping the oldest frame.
                            let mut frame = frame;
                            loop {
                                match tx.try_send(frame) {
                                    Ok(()) => break,
                                    Err(TrySendError::Full(f)) => {
                                        frame = f;
                                        if let Some(old) =
                                            rx_reader.as_ref().and_then(|r| r.try_recv().ok())
                                        {
                                            let _ = recycle_back.send(old.data);
                                        }
                                    }
                                    Err(TrySendError::Disconnected(_)) => return,
                                }
                            }
                        } else if tx.send(frame).is_err() {
                            return; // player dropped
                        }
                        n += 1;
                    }
                    // A pass that decodes nothing is an error, not a reason to retry forever.
                    if n == 0 || !feed.advance() {
                        break;
                    }
                    base += limit.unwrap_or(n);
                }
                eof2.store(true, Ordering::Release);
            })?;

        Ok(VideoPlayer {
            width: w,
            height: h,
            rgba,
            deep,
            float,
            matrix,
            rx,
            recycle,
            children,
            eof,
            error,
            current: None,
            pending: None,
            period: 1.0 / 30.0,
            serial: 0,
            live,
            frozen: false,
            reader_done,
            sound: None,
        })
    }

    /// The reader of a decoded film along a course of slices (`start`'s
    /// counterpart): `make(from)` decodes from `from` seconds into the file on,
    /// at `fps` frames a second of the cue's time, `fps / rate` a second of
    /// the course's. A pass whose decoder ends early holds its last picture.
    #[allow(clippy::too_many_arguments)]
    fn start_course(
        course: Arc<Course>,
        from: f64,
        make: impl Fn(f64) -> std::process::Command + Send + 'static,
        fps: f64,
        rate: f64,
        matrix: ColorMatrix,
        size: (u32, u32),
        rgba: bool,
        deep: bool,
        speed: Option<SpeedPlan>,
        convert: Option<Convert>,
    ) -> Result<VideoPlayer> {
        let (w, h) = size;
        let float = convert.as_ref().is_some_and(|c| c.float);
        let children = Children::new();
        let error = Arc::new(Mutex::new(None));
        let (children2, error2) = (children.clone(), error.clone());
        let sample = if deep { 2 } else { 1 };
        let frame_len = sample
            * if rgba {
                (w * h * 4) as usize
            } else {
                (w * h + 2 * (w / 2) * (h / 2)) as usize
            };
        let (tx, rx) = bounded::<VideoFrame>(QUEUE_FRAMES);
        let (recycle, recycle_rx) = unbounded::<Vec<u8>>();
        let eof = Arc::new(AtomicBool::new(false));
        let eof2 = eof.clone();
        let reader_done = Arc::new(AtomicBool::new(false));
        let reader_done2 = reader_done.clone();
        // With a keyframed speed the file is decoded at its own speed.
        let per_sec = if speed.is_some() { fps } else { fps / rate };
        std::thread::Builder::new()
            .name("video-reader".into())
            .spawn(move || {
                let _done = ReaderDone(reader_done2);
                let (said, over) = (error2.clone(), eof2.clone());
                let _said = crate::crash::OnPanic(move || {
                    *said.lock() = Some(super::audio::READER_PANICKED.into());
                    over.store(true, Ordering::Release);
                });
                let mut feed =
                    match CourseFeed::start(&children2, &error2, course, from, per_sec, make) {
                        Ok(feed) => feed,
                        Err(e) => {
                            *error2.lock() = Some(format!("{e:#}"));
                            eof2.store(true, Ordering::Release);
                            return;
                        }
                    };
                let mut convert = convert.map(|c| (c, Vec::new()));
                let mut read =
                    |out: &mut std::process::ChildStdout, buf: &mut Vec<u8>| match &mut convert {
                        None => out.read_exact(buf).is_ok(),
                        Some((c, raw)) => {
                            raw.resize(c.raw_len, 0);
                            if out.read_exact(raw).is_err() {
                                return false;
                            }
                            (c.f)(raw, buf);
                            true
                        }
                    };
                if let Some(plan) = speed {
                    // As `read_at_speed`: the frame of the file each frame of
                    // the cue's time wants, held or skipped to.
                    let mut current = vec![0u8; frame_len];
                    let mut held: Option<u64> = None;
                    let mut j: u64 = 0;
                    loop {
                        let t = j as f64 / fps;
                        let want = (plan.media_after(t) * fps).round().max(0.0) as u64;
                        while held.is_none_or(|h| h < want) {
                            match feed.step(&mut |out| read(out, &mut current)) {
                                super::slices::Step::End => {
                                    eof2.store(true, Ordering::Release);
                                    return;
                                }
                                _ => held = Some(held.map_or(0, |h| h + 1)),
                            }
                        }
                        let mut buf = recycle_rx
                            .try_recv()
                            .unwrap_or_else(|_| vec![0u8; frame_len]);
                        buf.resize(frame_len, 0);
                        buf.copy_from_slice(&current);
                        if tx
                            .send(VideoFrame {
                                pts: t,
                                hap: None,
                                data: buf,
                            })
                            .is_err()
                        {
                            return; // player dropped
                        }
                        j += 1;
                    }
                }
                let mut j: u64 = 0;
                loop {
                    let mut buf = recycle_rx
                        .try_recv()
                        .unwrap_or_else(|_| vec![0u8; frame_len]);
                    buf.resize(frame_len, 0);
                    match feed.step(&mut |out| read(out, &mut buf)) {
                        super::slices::Step::End => break,
                        // (Nothing is sent: the last picture stays up.)
                        super::slices::Step::Held => {}
                        super::slices::Step::Read => {
                            let frame = VideoFrame {
                                pts: j as f64 / fps,
                                hap: None,
                                data: buf,
                            };
                            if tx.send(frame).is_err() {
                                return; // player dropped
                            }
                        }
                    }
                    j += 1;
                }
                eof2.store(true, Ordering::Release);
            })?;
        Ok(VideoPlayer {
            width: w,
            height: h,
            rgba,
            deep,
            float,
            matrix,
            rx,
            recycle,
            children,
            eof,
            error,
            current: None,
            pending: None,
            period: 1.0 / 30.0,
            serial: 0,
            live: false,
            frozen: false,
            reader_done,
            sound: None,
        })
    }

    fn fill_pending(&mut self) {
        if self.pending.is_none() {
            self.pending = self.rx.try_recv().ok();
        }
    }

    /// True once the first frame has been decoded.
    pub fn ready(&mut self) -> bool {
        self.fill_pending();
        self.current.is_some() || self.pending.is_some()
    }

    /// Advance to the frame that should be on screen at media time `t`. A frozen
    /// camera keeps the frame it shows and lets go of the ones that arrive.
    /// Says how it kept up (`Keeping`; nothing for a camera, which shows its
    /// newest frame whatever its time).
    pub fn update(&mut self, t: f64) -> Keeping {
        if self.frozen && self.current.is_some() {
            for f in self.pending.take().into_iter().chain(self.rx.try_iter()) {
                let _ = self.recycle.send(f.data);
            }
            return Keeping::default();
        }
        let mut taken = 0u64;
        loop {
            self.fill_pending();
            let due = match &self.pending {
                Some(f) => self.live || f.pts <= t || self.current.is_none(),
                None => false,
            };
            if !due {
                break;
            }
            let next = self.pending.take();
            if let Some(old) = std::mem::replace(&mut self.current, next) {
                if let Some(now) = &self.current {
                    let step = now.pts - old.pts;
                    if step > 0.0 && step < 1.0 {
                        self.period = step;
                    }
                }
                let _ = self.recycle.send(old.data);
            }
            self.serial += 1;
            taken += 1;
        }
        if self.live {
            return Keeping::default();
        }
        keeping(
            taken,
            self.current.as_ref().map(|c| c.pts),
            self.pending.is_some() || self.eof.load(Ordering::Acquire),
            t,
            self.period,
        )
    }

    /// When the next frame is due, if it has arrived (for tests that put the
    /// clock on each frame).
    #[cfg(test)]
    fn next_pts(&mut self) -> Option<f64> {
        self.fill_pending();
        self.pending.as_ref().map(|f| f.pts)
    }

    /// Give it the voice that plays its source's sound (`live_sound`).
    pub fn with_sound(mut self, voice: super::audio::Voice) -> VideoPlayer {
        self.sound = Some(Box::new(voice));
        self
    }

    /// The voice playing its source's sound, if it has one. It is not the
    /// picture's clock (a live picture shows its newest frame), never holds
    /// up its start, and plays at the cue's level, pause and effects.
    pub fn sound(&self) -> Option<&super::audio::Voice> {
        self.sound.as_deref()
    }

    /// A camera, which has no end of its own.
    pub fn is_live(&self) -> bool {
        self.live
    }

    /// Hold a camera on the frame it shows (a pause that freezes live inputs),
    /// or let it go live again. While frozen, what arrives is let go at once, so
    /// nothing is kept to be shown late: let go, it shows the newest frame. (A
    /// file plays by its clock, which its cue holds: this is for cameras only.)
    pub fn set_frozen(&mut self, frozen: bool) {
        self.frozen = frozen && self.live;
    }

    pub fn current(&self) -> Option<&VideoFrame> {
        self.current.as_ref()
    }

    /// Tests: a player of `width` x `height` yuv420p frames showing a frame of
    /// `data` (serial 1), with no reader behind it.
    #[cfg(test)]
    pub fn showing(width: u32, height: u32, data: Vec<u8>) -> VideoPlayer {
        let (_tx, rx) = bounded(1);
        let (recycle, _) = unbounded();
        VideoPlayer {
            width,
            height,
            rgba: false,
            deep: false,
            float: false,
            matrix: ColorMatrix::Bt709,
            rx,
            recycle,
            children: Children::new(),
            eof: Arc::new(AtomicBool::new(true)),
            error: Arc::new(Mutex::new(None)),
            current: Some(VideoFrame {
                pts: 0.0,
                hap: None,
                data,
            }),
            pending: None,
            period: 1.0 / 30.0,
            serial: 1,
            live: false,
            frozen: false,
            reader_done: Arc::new(AtomicBool::new(true)),
            sound: None,
        }
    }

    /// All frames have been decoded and presented.
    pub fn finished(&mut self) -> bool {
        self.fill_pending();
        self.eof.load(Ordering::Acquire) && self.pending.is_none() && self.rx.is_empty()
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().clone()
    }

    /// Whether the reader thread has ended (for tests of leaks).
    #[cfg(test)]
    pub fn reader_done(&self) -> Arc<AtomicBool> {
        self.reader_done.clone()
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.children.close();
    }
}

/// Keep ffmpeg's stderr pipe from filling up, remembering the last error line
/// (not when `cut` says it was cut off on purpose: `playback::Children`).
pub fn spawn_stderr_drain(
    stderr: Option<std::process::ChildStderr>,
    error: Arc<Mutex<Option<String>>>,
    cut: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    let mut stderr = stderr?;
    std::thread::Builder::new()
        .name("ffmpeg-stderr".into())
        .spawn(move || {
            // Only the tail matters (it holds the error), and a chatty ffmpeg
            // can write a lot over a long show.
            let text = super::read_tail(&mut stderr, 8192);
            // (Read to its end, so it has ended: cut by then if on purpose.)
            let cut = cut.load(Ordering::SeqCst);
            match last_complaint(&text) {
                Some((line, _)) if cut => log::debug!("ffmpeg, cut off on purpose: {line}"),
                Some((line, false)) => {
                    log::warn!("ffmpeg: {line}");
                    *error.lock() = Some(line.to_string());
                }
                Some((line, true)) => log::debug!("ffmpeg: {line}"),
                None => {}
            }
        })
        .ok()
}

/// The line of FFmpeg's last words that says what went wrong: the last one
/// that isn't harmless, else the last (and true: it is harmless).
fn last_complaint(text: &str) -> Option<(&str, bool)> {
    let mut lines = text.lines().rev().filter(|l| !l.trim().is_empty());
    let last = lines.clone().next()?;
    Some(match lines.find(|l| !harmless(l)) {
        Some(l) => (l, false),
        None => (last, true),
    })
}

/// What FFmpeg prints as an error about a file that plays perfectly well: not
/// worth a warning (the Sintel trailer said one of these each time it opened,
/// 153 times in an hour's test) nor the reason given if the cue fails.
const HARMLESS: &[&str] = &[
    // A QuickTime file whose chapter list points at a track it doesn't have.
    "Referenced QT chapter track not found",
];

fn harmless(line: &str) -> bool {
    HARMLESS.iter().any(|h| line.contains(h))
}

pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// RGBA, one byte a channel; at `ImageDepth::Sixteen` two (little-endian).
    pub data: Vec<u8>,
    pub depth: ImageDepth,
}

/// How many bits a channel of an `RgbaImage` holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageDepth {
    /// `rgba`: what every picture drawn here (text, shapes, cards) is.
    #[default]
    Eight,
    /// `rgba64le`, for `Rgba16Unorm`: a still of more than 8 bits for a
    /// 16-bit display (`load_image(.., deep)`).
    Sixteen,
    /// Half floats (little-endian), for `Rgba16Float`: an EXR's light for a
    /// 16-bit display, sRGB-encoded and kept past SDR white
    /// (`media::linear`, `load_linear`).
    Float,
}

impl ImageDepth {
    /// Bytes a channel.
    pub fn sample_bytes(self) -> usize {
        match self {
            ImageDepth::Eight => 1,
            ImageDepth::Sixteen | ImageDepth::Float => 2,
        }
    }
}

/// FFmpeg's arguments for a scene-linear picture's first frame as its
/// decoder gives it: its own size and pixel format, no filter (FFmpeg's
/// conversions clip floats at 1: `media::linear`).
fn linear_args(path: &Path) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec!["-i".into(), path.into()];
    args.extend(["-frames:v", "1", "-f", "rawvideo", "pipe:1"].map(std::ffi::OsString::from));
    args
}

/// Decode a scene-linear still (an EXR: `media::linear::is_linear`) on a
/// background thread: read in its own pixel format (`info.pix_fmt`) at its
/// own size, made `linear::out_size` (never larger than `size`), and turned into
/// RGBA by the rule in `media::linear`: half floats past SDR white with
/// `deep` (`ImageDepth::Float`), 8 bits clipped at white without.
pub fn load_linear(
    ff: &Ffmpeg,
    path: &Path,
    info: &VideoInfo,
    size: (u32, u32),
    deep: bool,
) -> Receiver<Result<RgbaImage, String>> {
    let (tx, rx) = bounded(1);
    let layout = super::linear::layout(&info.pix_fmt);
    let native = info.coded;
    let (w, h) = super::linear::out_size(native, size);
    let big = super::linear::too_big(native);
    let depth = if deep {
        ImageDepth::Float
    } else {
        ImageDepth::Eight
    };
    let mut cmd = ff.command();
    cmd.args(linear_args(path));
    let pix_fmt = info.pix_fmt.clone();
    let _ = std::thread::Builder::new()
        .name("image-loader".into())
        .spawn(move || {
            let result = (|| {
                // Refused before FFmpeg is asked: it would be read whole.
                if let Some(why) = big {
                    return Err(why);
                }
                let layout = layout
                    .ok_or_else(|| format!("this picture's pixel format ({pix_fmt}) isn't read"))?;
                let out = cmd.output().map_err(|e| format!("starting ffmpeg: {e}"))?;
                if out.stdout.len() < layout.len(native) {
                    return Err(format!(
                        "image decode failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                let mut data = Vec::new();
                super::linear::convert(&out.stdout, &layout, native, (w, h), depth, &mut data);
                Ok(RgbaImage {
                    width: w,
                    height: h,
                    data,
                    depth,
                })
            })();
            let _ = tx.send(result);
        });
    rx
}

/// FFmpeg's arguments for a still decoded at `size` in `pix_fmt`.
fn image_args(path: &Path, size: (u32, u32), pix_fmt: &str) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec!["-i".into(), path.into()];
    args.extend(
        [
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={}:{}:flags=bicubic", size.0, size.1),
            "-f",
            "rawvideo",
            "-pix_fmt",
            pix_fmt,
            "pipe:1",
        ]
        .map(std::ffi::OsString::from),
    );
    args
}

/// Decode a still image to RGBA on a background thread: 8 bits a channel,
/// or with `deep` (a 16-bit display shows it, and its file has more than 8
/// bits: `Engine::signature`) 16 (`rgba64le`, `ImageDepth::Sixteen`).
pub fn load_image(
    ff: &Ffmpeg,
    path: &Path,
    size: (u32, u32),
    deep: bool,
) -> Receiver<Result<RgbaImage, String>> {
    let (tx, rx) = bounded(1);
    let (pix_fmt, depth) = if deep {
        ("rgba64le", ImageDepth::Sixteen)
    } else {
        ("rgba", ImageDepth::Eight)
    };
    let mut cmd = ff.command();
    cmd.args(image_args(path, size, pix_fmt));
    let _ = std::thread::Builder::new()
        .name("image-loader".into())
        .spawn(move || {
            let result = (|| {
                let out = cmd.output().map_err(|e| format!("starting ffmpeg: {e}"))?;
                let expected = (size.0 * size.1 * 4) as usize * depth.sample_bytes();
                if out.stdout.len() < expected {
                    return Err(format!(
                        "image decode failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                let mut data = out.stdout;
                data.truncate(expected);
                Ok(RgbaImage {
                    width: size.0,
                    height: size.1,
                    data,
                    depth,
                })
            })();
            let _ = tx.send(result);
        });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every frame of a player that plays once, in order, as fast as it decodes.
    fn every_frame(mut p: VideoPlayer) -> Vec<Vec<u8>> {
        let t0 = std::time::Instant::now();
        let mut out = Vec::new();
        loop {
            assert!(t0.elapsed().as_secs() < 30, "never ended");
            // The clock is put on each frame as it arrives: none is passed over.
            if let Some(pts) = p.next_pts() {
                p.update(pts);
                if let Some(f) = p.current() {
                    out.push(f.data.clone());
                }
                continue;
            }
            if p.finished() {
                return out;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn without_deinterlacing_a_files_filters_are_what_they_always_were() {
        let tail = "out_range=tv,format=yuv420p";
        assert_eq!(
            file_filters(None, "", 320, 240, tail),
            "scale=320:240:flags=bicubic:out_range=tv,format=yuv420p"
        );
        assert_eq!(
            file_filters(None, "setpts=PTS/2.000000,", 320, 240, tail),
            "setpts=PTS/2.000000,scale=320:240:flags=bicubic:out_range=tv,format=yuv420p"
        );
        // Deinterlacing goes first, before the speed and the scaling (it
        // needs the fields as they were coded).
        assert!(
            file_filters(Some(crate::media::ffmpeg::BWDIF), "", 320, 240, tail)
                .starts_with("bwdif=mode=send_frame:parity=auto:deint=all,scale=320:240")
        );
        assert_eq!(
            live_output_args(64, 36, None)[6],
            "scale=64:36:flags=bicubic:out_range=tv,format=yuv420p"
        );
        assert!(live_output_args(64, 36, Some("yadif"))[6].starts_with("yadif,scale=64:36"));
    }

    #[test]
    fn an_interlaced_file_is_said_so_and_deinterlaced_frame_for_frame() {
        let Some((ff, progressive)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let Some(clip) = crate::media::interlaced_clip(&ff) else {
            return;
        };
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        assert!(vi.interlaced, "FFprobe gives it a field order");
        let pv = ff.probe(&progressive).expect("probe");
        assert!(!pv.video.as_ref().expect("video").interlaced);
        assert!(
            matches!(ff.deinterlacer(), Ok(Some(_))),
            "this FFmpeg has bwdif or yadif"
        );
        let decode = |deinterlace: bool| {
            let p = VideoPlayer::spawn_decoding(
                &ff,
                &clip,
                vi,
                0.0,
                Playback::Once { duration: None },
                (320, 240),
                1.0,
                None,
                deinterlace,
                false,
            )
            .expect("spawn");
            every_frame(p)
        };
        let (woven, whole) = (decode(false), decode(true));
        // One picture a frame either way: the same count, at the frame rate.
        assert_eq!(woven.len(), whole.len());
        assert!((20..=30).contains(&whole.len()), "{} frames", whole.len());
        let mean = |frames: &[Vec<u8>]| {
            frames
                .iter()
                .map(|f| crate::media::combing(f, 320, 240))
                .sum::<f64>()
                / frames.len().max(1) as f64
        };
        let (before, after) = (mean(&woven), mean(&whole));
        assert!(
            after < before / 2.0,
            "combing {before:.2} left as it was ({after:.2})"
        );
    }

    /// Wait up to `secs` for every flag to be set.
    fn all_set(flags: &[Arc<AtomicBool>], secs: u64) -> bool {
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs() < secs {
            if flags.iter().all(|f| f.load(Ordering::Acquire)) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn dropping_a_player_ends_its_reader_thread() {
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        let mut flags = Vec::new();
        for _ in 0..3 {
            let mut p = VideoPlayer::spawn(
                &ff,
                &clip,
                vi,
                0.0,
                Playback::Once { duration: None },
                (320, 180),
            )
            .expect("spawn");
            // Let the decoder get ahead, so the frame queue is full and the
            // reader is blocked on it.
            let t0 = std::time::Instant::now();
            // Starting FFmpeg can take a while on a loaded runner; what the test
            // is about is what happens after.
            while !p.ready() {
                assert!(t0.elapsed().as_secs() < 45, "no first frame");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
            flags.push(p.reader_done());
            drop(p);
        }
        assert!(all_set(&flags, 5), "a reader thread outlived its player");
    }

    #[test]
    fn ffmpeg_that_will_not_start_is_an_error_on_the_player_not_a_wait_in_spawn() {
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        let broken = Ffmpeg {
            ffmpeg: std::path::PathBuf::from("/no/such/ffmpeg"),
            ffprobe: ff.ffprobe.clone(),
        };
        // The process is started by the reader thread, so this returns at once...
        let mut p = VideoPlayer::spawn(
            &broken,
            &clip,
            vi,
            0.0,
            Playback::Once { duration: None },
            (64, 36),
        )
        .expect("spawn returns without starting the process");
        // ...and the failure is what the player then says.
        let t0 = std::time::Instant::now();
        while !p.finished() {
            assert!(t0.elapsed().as_secs() < 10, "it never said it had failed");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!p.ready());
        let why = p.error().expect("an error");
        assert!(why.contains("starting ffmpeg"), "{why}");
    }

    #[test]
    fn a_clip_with_transparency_is_decoded_to_rgba() {
        let Some((ff, _)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let dir = std::env::temp_dir().join("newq_test_alpha");
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("alpha.mov");
        // Half-transparent red, in ProRes 4444.
        let made = ff
            .command()
            .args(["-y", "-f", "lavfi", "-i"])
            .arg("color=c=red@0.5:s=64x64:d=1:r=25,format=yuva444p10le")
            .args(["-c:v", "prores_ks", "-profile:v", "4444"])
            .args(["-pix_fmt", "yuva444p10le"])
            .arg(&clip)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !made {
            // A build of ffmpeg without the ProRes encoder can't make the clip.
            assert!(
                std::env::var_os("NEWQ_REQUIRE_MEDIA").is_none(),
                "ffmpeg could not make the alpha clip"
            );
            return;
        }
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        assert!(vi.has_alpha, "ProRes 4444 has an alpha channel");
        let mut p = VideoPlayer::spawn(
            &ff,
            &clip,
            vi,
            0.0,
            Playback::Once { duration: None },
            (64, 64),
        )
        .expect("spawn");
        let t0 = std::time::Instant::now();
        while !p.ready() {
            assert!(t0.elapsed().as_secs() < 10, "no first frame");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        p.update(0.0);
        assert!(p.rgba);
        let f = p.current().expect("a frame");
        assert_eq!(f.data.len(), 64 * 64 * 4);
        let (r, a) = (f.data[0], f.data[3]);
        assert!(r > 200, "red: {r}");
        assert!((i32::from(a) - 127).abs() <= 2, "half transparent: {a}");
        // A picture without transparency stays on the yuv path.
        let (_, plain) = crate::media::test_media("testsrc_10s.mp4").unwrap();
        assert!(!ff.probe(&plain).unwrap().video.unwrap().has_alpha);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hardware_decoding_asks_ffmpeg_and_still_decodes_what_it_cannot() {
        assert_eq!(hw_input_args(true), ["-hwaccel", "auto"]);
        assert!(hw_input_args(false).is_empty());
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        // Where there is no hardware (as here) FFmpeg decodes in software.
        set_hw_decode(true);
        let p = VideoPlayer::spawn(
            &ff,
            &clip,
            vi,
            0.0,
            Playback::Once { duration: None },
            (320, 180),
        );
        let mut p = p.expect("spawn");
        let t0 = std::time::Instant::now();
        let ok = loop {
            if p.ready() {
                break true;
            }
            if t0.elapsed().as_secs() > 10 {
                break false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        set_hw_decode(false);
        assert!(ok, "no frame with hardware decoding asked for");
    }

    #[test]
    fn a_ramped_speed_shows_the_frames_the_plan_has_got_to() {
        use crate::show::Animated;
        use crate::speed::SpeedMap;
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        // Double speed from the start: ten seconds of file in five.
        let mut a = Animated::new(2.0);
        a.set_key(0.0, 2.0);
        let plan = SpeedPlan {
            map: std::sync::Arc::new(SpeedMap::new(&a)),
            t0: 0.0,
        };
        let mut p = VideoPlayer::spawn_at_rate(
            &ff,
            &clip,
            vi,
            0.0,
            Playback::Once { duration: None },
            (160, 90),
            1.0,
            Some(plan),
        )
        .expect("spawn");
        let t0 = std::time::Instant::now();
        let mut last_pts = -1.0;
        let mut frames = 0u64;
        // Step the clock a frame at a time until the picture has ended.
        let mut t = 0.0;
        loop {
            assert!(t0.elapsed().as_secs() < 30, "never ended");
            p.update(t);
            if let Some(f) = p.current()
                && f.pts > last_pts
            {
                last_pts = f.pts;
                frames += 1;
            }
            if p.finished() {
                break;
            }
            t += 1.0 / vi.fps;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let secs = last_pts + 1.0 / vi.fps;
        assert!(
            (secs - 5.0).abs() < 0.3,
            "{secs} s of picture, {frames} frames"
        );
    }

    #[test]
    fn a_looping_picture_follows_a_keyframed_speed_through_its_passes() {
        use crate::show::Animated;
        use crate::speed::SpeedMap;
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        // Two passes of two seconds at double speed: two seconds of picture.
        let mut a = Animated::new(2.0);
        a.set_key(0.0, 2.0);
        let plan = SpeedPlan {
            map: std::sync::Arc::new(SpeedMap::new(&a)),
            t0: 0.0,
        };
        let mut p = VideoPlayer::spawn_at_rate(
            &ff,
            &clip,
            vi,
            0.0,
            Playback::Slice {
                len: 2.0,
                passes: Some(2),
            },
            (160, 90),
            1.0,
            Some(plan),
        )
        .expect("spawn");
        let t0 = std::time::Instant::now();
        let (mut last_pts, mut t) = (-1.0, 0.0);
        loop {
            assert!(t0.elapsed().as_secs() < 30, "never ended");
            p.update(t);
            if let Some(f) = p.current() {
                last_pts = f64::max(last_pts, f.pts);
            }
            if p.finished() {
                break;
            }
            t += 1.0 / vi.fps;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let secs = last_pts + 1.0 / vi.fps;
        assert!((secs - 2.0).abs() < 0.3, "{secs} s of picture");
    }

    /// A two-second Hap clip made with FFmpeg, 640 by 360 at the source's rate.
    fn hap_clip(ff: &Ffmpeg, src: &Path, name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("newq_test_hap_player");
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join(format!("{name}.mov"));
        let ok = ff
            .command()
            .args(["-y", "-i"])
            .arg(src)
            .args([
                "-t",
                "2",
                "-vf",
                "scale=640:360",
                "-c:v",
                "hap",
                "-format",
                name,
                "-an",
            ])
            .arg(&clip)
            .status()
            .unwrap()
            .success();
        assert!(ok, "ffmpeg could not make the Hap clip");
        clip
    }

    /// Every frame a player delivers, as (time, format), until it ends: the
    /// clock is put on each frame as it comes, so none is passed over.
    fn all_frames(p: &mut VideoPlayer) -> Vec<(f64, Option<HapFormat>)> {
        let t0 = std::time::Instant::now();
        let mut out = Vec::new();
        loop {
            assert!(t0.elapsed().as_secs() < 30, "never ended");
            match p.next_pts() {
                Some(t) => {
                    p.update(t);
                    let f = p.current().unwrap();
                    out.push((f.pts, f.hap));
                }
                None if p.finished() => return out,
                None => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
    }

    #[test]
    fn a_hap_file_is_played_as_the_frames_it_holds() {
        use crate::show::Animated;
        use crate::speed::SpeedMap;
        let Some((ff, src)) = crate::media::test_media_with_hap("testsrc_10s.mp4") else {
            return;
        };
        let clip = hap_clip(&ff, &src, "hap_alpha");
        let info = ff.probe(&clip).expect("probe");
        let vi = info.video.as_ref().expect("a video stream");
        assert_eq!((vi.codec.as_str(), vi.coded), ("hap", (640, 360)));
        // Only a card that reads block-compressed textures plays it this way.
        set_bc_supported(false);
        assert!(!plays_as_hap(vi));
        set_bc_supported(true);
        assert!(plays_as_hap(vi));
        let plain = ff.probe(&src).unwrap().video.unwrap();
        assert!(!plays_as_hap(&plain), "an ordinary file is not");
        set_bc_supported(false);

        let fps = vi.fps;
        let once = Playback::Once { duration: None };
        // At its own speed: a frame every 1/fps, each a Hap Alpha texture.
        let mut p = VideoPlayer::spawn_hap(&ff, &clip, vi, 0.0, once, 1.0, None).unwrap();
        assert_eq!((p.width, p.height), (640, 360));
        let frames = all_frames(&mut p);
        assert!(
            (fps * 2.0 - frames.len() as f64).abs() <= 2.0,
            "{} frames",
            frames.len()
        );
        assert!(frames.iter().all(|f| f.1 == Some(HapFormat::Dxt5)));
        assert!((frames[1].0 - 1.0 / fps).abs() < 1e-9);
        // At double speed the same frames come twice as fast.
        let mut p = VideoPlayer::spawn_hap(&ff, &clip, vi, 0.0, once, 2.0, None).unwrap();
        let fast = all_frames(&mut p);
        assert_eq!(fast.len(), frames.len());
        assert!((fast[1].0 - 0.5 / fps).abs() < 1e-9);
        // Along keyframes: the plan's times.
        let mut a = Animated::new(2.0);
        a.set_key(0.0, 2.0);
        let plan = SpeedPlan {
            map: std::sync::Arc::new(SpeedMap::new(&a)),
            t0: 0.0,
        };
        let mut p = VideoPlayer::spawn_hap(&ff, &clip, vi, 0.0, once, 1.0, Some(plan)).unwrap();
        let planned = all_frames(&mut p);
        assert!((planned.last().unwrap().0 - fast.last().unwrap().0).abs() < 0.01);
        // A loop of the first second, twice: the frames of both passes, one run of times.
        let slice = Playback::Slice {
            len: 1.0,
            passes: Some(2),
        };
        let mut p = VideoPlayer::spawn_hap(&ff, &clip, vi, 0.0, slice, 1.0, None).unwrap();
        let looped = all_frames(&mut p);
        assert!(
            (fps * 2.0 - looped.len() as f64).abs() <= 2.0,
            "{} frames",
            looped.len()
        );
        assert!(
            looped.windows(2).all(|w| w[1].0 > w[0].0),
            "times only go forward"
        );
        assert!((looped.last().unwrap().0 - 2.0).abs() < 0.1);
        // Starting part way in.
        let mut p = VideoPlayer::spawn_hap(&ff, &clip, vi, 1.0, once, 1.0, None).unwrap();
        let later = all_frames(&mut p);
        assert!(
            (fps - later.len() as f64).abs() <= 2.0,
            "{} frames",
            later.len()
        );
        let _ = std::fs::remove_dir_all(clip.parent().unwrap());
    }

    #[test]
    fn a_harmless_complaint_is_not_taken_for_the_error() {
        assert!(harmless(
            "[in#0 @ 0x78ec18000] Referenced QT chapter track not found"
        ));
        assert!(!harmless(
            "[in#0 @ 0x78ec18000] Error opening input: No such file"
        ));
        assert!(!harmless("Invalid data found when processing input"));
        // A real error before the harmless line is the one kept.
        let text = "moov atom not found\n[in#0 @ 0x1] Referenced QT chapter track not found\n\n";
        assert_eq!(last_complaint(text), Some(("moov atom not found", false)));
        // Only the harmless line: said, but quietly.
        let text = "[in#0 @ 0x1] Referenced QT chapter track not found\n";
        assert_eq!(last_complaint(text), Some((text.trim_end(), true)));
        assert_eq!(last_complaint("\n  \n"), None);
    }

    #[test]
    fn a_look_says_whether_decoding_keeps_up() {
        let frame = 1.0 / 30.0;
        // One frame, on time; the next not due yet.
        let k = keeping(1, Some(1.0), true, 1.0 + 0.5 * frame, frame);
        assert_eq!((k.shown, k.dropped, k.looks, k.behind), (1, 0, 1, 0));
        // Three came up at once: two passed over.
        let k = keeping(3, Some(1.0), true, 1.0, frame);
        assert_eq!((k.shown, k.dropped), (1, 2));
        // Nothing newer has come and the frame shown is far behind its time.
        let k = keeping(0, Some(1.0), false, 1.3, frame);
        assert_eq!((k.shown, k.looks, k.behind), (0, 1, 1));
        assert!((k.worst_lag - (0.3 - frame)).abs() < 1e-9);
        // Waiting a little for the next frame is no lag.
        let k = keeping(0, Some(1.0), false, 1.0 + 1.5 * frame, frame);
        assert_eq!(k.behind, 0);
        // The file is over: its last frame is held, not late.
        let k = keeping(0, Some(1.0), true, 5.0, frame);
        assert_eq!((k.behind, k.worst_lag), (0, 0.0));
        // No frame yet: not a look.
        assert_eq!(keeping(0, None, false, 1.0, frame).looks, 0);
        let mut sum = Keeping::default();
        sum.add(Keeping {
            shown: 2,
            worst_lag: 0.1,
            ..Keeping::default()
        });
        sum.add(Keeping {
            shown: 1,
            worst_lag: 0.05,
            ..Keeping::default()
        });
        assert_eq!(sum.shown, 3);
        assert_eq!(sum.worst_lag, 0.1);
        assert_eq!(
            sum.since(&Keeping {
                shown: 1,
                ..Keeping::default()
            })
            .shown,
            2
        );
    }

    #[test]
    fn decode_size_only_downscales() {
        assert_eq!(decode_size((1280, 720), (1920, 1080), false), (1280, 720));
        assert_eq!(decode_size((3840, 2160), (1920, 1080), false), (1920, 1080));
        assert_eq!(decode_size((1920, 1080), (1080, 1920), false), (1080, 608));
        assert_eq!(decode_size((1920, 1080), (1080, 1920), true), (1920, 1080));
        assert_eq!(decode_size((641, 361), (4000, 4000), false), (640, 360));
    }
    /// A live source whose frames come further apart than the rate it claims
    /// (as a Mac's screen capture does, by far) is written frame for frame,
    /// not padded out with copies.
    #[test]
    fn a_live_picture_is_passed_on_frame_for_frame_with_no_copies() {
        let Some((ff, _)) = crate::media::test_media("tone_5s.wav") else {
            return;
        };
        // Thirty frames a second claimed, three a second delivered, for 2 s.
        let mut cmd = ff.command();
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=30,select='not(mod(n,10))'",
            "-t",
            "2",
        ]);
        cmd.args(live_output_args(64, 64, None));
        let out = cmd.output().expect("ffmpeg runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let frames = out.stdout.len() / (64 * 64 * 3 / 2);
        assert!((5..=7).contains(&frames), "{frames} frames for 6 captured");
    }
}
