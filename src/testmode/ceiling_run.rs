//! The ceiling part as it plays (`ceiling` is the judging): make its clips
//! from the test film with FFmpeg on this computer (1080p and 4K, H.264 and
//! Hap, and the codecs the show itself uses where this FFmpeg can make them;
//! nothing is downloaded but the film every test uses), read the show's own
//! clips for the estimate of its heaviest moment, then put the part's show in
//! the place of the user's and step the load up and back as `ceiling::Stepper`
//! says, measuring each step, and put everything back.
//!
//! Hardware decoding is left as this computer's setting has it, and said.
//! Runs on a computer alone (`UiState::decode_refusal`, as the decoding
//! comparison) and never in Show mode (`refusal`).

use super::analysis::{Finding, Severity, Verdict};
use super::assets::{self, Fetch, Kind};
use super::ceiling::{self, Clip, FamilyResult, Load, Look, Moment, Size, StepStats, Stepper};
use super::plan::{DisplayChoice, SoundChoice};
use super::session::{Done, End, MemoryWatch, clock};
use crate::engine::Engine;
use crate::media::ffmpeg::{Ffmpeg, output_cancellable};
use crate::show::{CueId, CueKind, Show};
use crate::stats::{Inputs, StatsLog};
use crate::ui::{TestStash, UiState};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// The most of the show's files read for the estimate.
const MOST_PROBED: usize = 300;
/// How many of the show's own kinds of video (beyond H.264 and Hap) are tried.
const MOST_OWN_KINDS: usize = 2;

/// Why the part can't start here now, if it can't: Show mode, then what
/// keeps the decoding comparison to a computer alone (a show network, a
/// follower), then what keeps any test from starting.
pub fn refusal(st: &UiState) -> Option<String> {
    // (Between the parts of a run the test's show is in Show mode, not the user's.)
    if st.show_mode && !st.holds_test() {
        return Some(
            "Not in Show mode: finding the ceiling loads this computer until it can't keep up. Leave Show mode first."
                .into(),
        );
    }
    st.decode_refusal().map(|why| {
        why.replace(
            "The hardware decoding comparison is about one computer's own decoding",
            "Finding the ceiling is about one computer's own playing",
        )
        .replace(
            "the computer you want to compare",
            "the computer you want to measure",
        )
    })
}

/// What the part does, for the window's "What does this do?".
pub const WHAT_IT_DOES: &str = "Steps the load up on this computer alone until it can't keep up: more and more layers of 1080p and then 4K video (H.264 and Hap, and the codecs your show uses where they can be made here), then more sound channels. Each step is held long enough to judge late or dropped frames, decoding falling behind and stalls; then it steps back to find the last step that kept up, and compares your show's heaviest moment with it. At most 10 minutes; the clips are made from the test film on this computer and kept for next time.";

/// The clips made, and what came of the rest.
pub struct Made {
    pub clips: Vec<(Load, PathBuf)>,
    /// Kinds that couldn't be made here, with why.
    pub unmade: Vec<(Load, String)>,
    /// The show's moments (`ceiling::moments`).
    pub moments: Vec<Moment>,
    /// Lines for the report on how the clips were made.
    pub notes: Vec<String>,
}

/// The part getting ready: the film fetched, then the clips made and the
/// show's files read on a thread.
pub struct CeilPrep {
    fetch: Option<Fetch>,
    rx: Option<Receiver<Result<Made, String>>>,
    cancel: Arc<AtomicBool>,
    pub since: Instant,
    pub displays: Vec<DisplayChoice>,
    pub sound: SoundChoice,
    log_dir: PathBuf,
    ff: Ffmpeg,
    /// What is being done, for the window.
    pub doing: Arc<parking_lot::Mutex<String>>,
    /// How long the steps are held (the default, but in the smoke test).
    timing: ceiling::Timing,
}

impl CeilPrep {
    pub fn start(
        ff: Ffmpeg,
        log_dir: &Path,
        displays: Vec<DisplayChoice>,
        sound: SoundChoice,
        download: bool,
    ) -> CeilPrep {
        let wanted: Vec<&'static assets::Asset> = assets::find("bbb_60").into_iter().collect();
        let fetch = assets::start(ff.clone(), assets::cache_dir(log_dir), wanted, download);
        CeilPrep {
            fetch: Some(fetch),
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            since: Instant::now(),
            displays,
            sound,
            log_dir: log_dir.to_path_buf(),
            ff,
            doing: Arc::new(parking_lot::Mutex::new(
                "Getting the test film ready".into(),
            )),
            timing: ceiling::Timing::default(),
        }
    }

    /// Ready with no film to fetch (the tests, which give `CeilRun::launch`
    /// their clips), its steps held as `timing` says.
    #[cfg(test)]
    pub fn for_tests(ff: Ffmpeg, log_dir: &Path, timing: ceiling::Timing) -> CeilPrep {
        CeilPrep {
            fetch: None,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            since: Instant::now(),
            displays: Vec::new(),
            sound: SoundChoice {
                device: None,
                muted: true,
            },
            log_dir: log_dir.to_path_buf(),
            ff,
            doing: Default::default(),
            timing,
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(f) = &self.fetch {
            f.cancel();
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// One look: the clips once made (`Err`: why it can't go on). `show` is
    /// the user's (read for the estimate once the film is ready).
    pub fn ready(&mut self, show: &Show) -> Option<Result<Made, String>> {
        if let Some(f) = &self.fetch {
            if !f.finished() {
                return None;
            }
            if self.cancelled() || f.status.lock().cancelled {
                return Some(Err("Cancelled".into()));
            }
            let source = f
                .status
                .lock()
                .resolved
                .get("bbb_60")
                .map(|r| r.path.clone());
            self.fetch = None;
            let Some(source) = source else {
                return Some(Err(
                    "the film the clips are made from isn't available".into()
                ));
            };
            let (tx, rx) = channel();
            let (ff, cancel, doing) = (self.ff.clone(), self.cancel.clone(), self.doing.clone());
            let dir = assets::cache_dir(&self.log_dir);
            let files = show_files(show);
            let show = show.clone();
            let limit = Duration::from_secs_f64(ceiling::PREP_LIMIT_SECS)
                .saturating_sub(self.since.elapsed());
            let started = std::thread::Builder::new()
                .name("ceiling-clips".into())
                .spawn(move || {
                    let _said = crate::crash::OnPanic(|| {
                        log::error!("test mode: the thread making the ceiling's clips stopped")
                    });
                    let _ = tx.send(make_all(
                        &ff, &source, &dir, &show, &files, &cancel, &doing, limit,
                    ));
                });
            if let Err(e) = started {
                return Some(Err(format!("no thread to make the clips on: {e}")));
            }
            self.rx = Some(rx);
            return None;
        }
        match self.rx.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("making the clips stopped unexpectedly".into()))
            }
            Ok(_) if self.cancelled() => Some(Err("Cancelled".into())),
            Ok(Err(why)) => Some(Err(why)),
            Ok(Ok(m)) if m.clips.is_empty() => Some(Err(format!(
                "no clip could be made here ({})",
                m.unmade
                    .first()
                    .map_or("none was tried".to_string(), |u| u.1.clone())
            ))),
            Ok(Ok(m)) => Some(Ok(m)),
        }
    }
}

/// The files of the show's video and sound cues, each once.
fn show_files(show: &Show) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    for c in &show.cues {
        if let CueKind::Video(m) | CueKind::Audio(m) = &c.kind
            && !m.file.as_os_str().is_empty()
            && !v.contains(&m.file)
        {
            v.push(m.file.clone());
        }
        if v.len() >= MOST_PROBED {
            break;
        }
    }
    v
}

/// How a kind of clip is made: its file's extension, how long it is (Hap,
/// ProRes and DNxHR are big), and FFmpeg's encoder choices, best first.
fn recipes(
    codec: &str,
    has: &impl Fn(&str) -> bool,
) -> Option<(&'static str, u32, Vec<Vec<String>>)> {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let pick = |table: &[(&str, &[&str])]| -> Vec<Vec<String>> {
        table
            .iter()
            .filter(|(name, _)| has(name))
            .map(|(name, opts)| {
                let mut a = v(&["-c:v", name]);
                a.extend(v(opts));
                a
            })
            .collect()
    };
    let (ext, secs, choices) = match codec {
        "h264" => (
            "mp4",
            10,
            super::decode::encoders(has)
                .into_iter()
                .map(|(_, a)| a)
                .collect(),
        ),
        "hap" => ("mov", 4, pick(&[("hap", &["-format", "hap"])])),
        "hevc" => (
            "mp4",
            6,
            pick(&[
                (
                    "libx265",
                    &[
                        "-preset",
                        "ultrafast",
                        "-b:v",
                        "30M",
                        "-tag:v",
                        "hvc1",
                        "-pix_fmt",
                        "yuv420p",
                    ],
                ),
                ("hevc_videotoolbox", &["-b:v", "30M", "-tag:v", "hvc1"]),
                ("hevc_nvenc", &["-b:v", "30M", "-tag:v", "hvc1"]),
                ("hevc_amf", &["-b:v", "30M", "-tag:v", "hvc1"]),
                ("hevc_qsv", &["-b:v", "30M", "-tag:v", "hvc1"]),
                ("hevc_mf", &["-b:v", "30M", "-tag:v", "hvc1"]),
            ]),
        ),
        "prores" => (
            "mov",
            4,
            pick(&[("prores_ks", &["-profile:v", "2", "-pix_fmt", "yuv422p10le"])]),
        ),
        "dnxhd" => (
            "mov",
            4,
            pick(&[("dnxhd", &["-profile:v", "dnxhr_hq", "-pix_fmt", "yuv422p"])]),
        ),
        "mpeg4" => ("mp4", 6, pick(&[("mpeg4", &["-q:v", "3"])])),
        "mpeg2video" => ("mpg", 6, pick(&[("mpeg2video", &["-q:v", "3"])])),
        "mjpeg" => (
            "mov",
            4,
            pick(&[("mjpeg", &["-q:v", "3", "-pix_fmt", "yuvj420p"])]),
        ),
        "vp9" => (
            "webm",
            4,
            pick(&[(
                "libvpx-vp9",
                &["-deadline", "realtime", "-cpu-used", "8", "-b:v", "20M"],
            )]),
        ),
        _ => return None,
    };
    Some((ext, secs, choices))
}

/// Make every clip (or say why one couldn't be), and read the show's files.
#[allow(clippy::too_many_arguments)]
fn make_all(
    ff: &Ffmpeg,
    source: &Path,
    dir: &Path,
    show: &Show,
    files: &[PathBuf],
    cancel: &Arc<AtomicBool>,
    doing: &parking_lot::Mutex<String>,
    limit: Duration,
) -> Result<Made, String> {
    let began = Instant::now();
    sweep_parts(dir, STALE_PART);
    *doing.lock() = "Reading your show's clips".into();
    let mut read: HashMap<PathBuf, Clip> = HashMap::new();
    for f in files {
        if cancel.load(Ordering::Relaxed) || began.elapsed() > limit / 4 {
            break;
        }
        if let Ok(info) = ff.probe(f) {
            let (codec, width, height) = info
                .video
                .as_ref()
                .filter(|_| !info.is_still)
                .map_or((String::new(), 0, 0), |v| {
                    (v.codec.clone(), v.width, v.height)
                });
            read.insert(
                f.clone(),
                Clip {
                    codec,
                    width,
                    height,
                    channels: u32::from(info.audio_channels),
                    duration: info.duration,
                },
            );
        }
    }
    let moments = ceiling::moments(show, |p| read.get(p).cloned());
    let has = |name: &str| ff.has_encoder(name);
    let mut wanted: Vec<(String, Size)> = vec![
        ("h264".into(), Size::Hd),
        ("hap".into(), Size::Hd),
        ("h264".into(), Size::Uhd),
        ("hap".into(), Size::Uhd),
    ];
    let mut own = 0;
    for (codec, size) in ceiling::show_kinds(&moments) {
        if codec.is_empty() || wanted.contains(&(codec.clone(), size)) || own >= MOST_OWN_KINDS {
            continue;
        }
        wanted.push((codec, size));
        own += 1;
    }
    let mut made = Made {
        clips: Vec::new(),
        unmade: Vec::new(),
        moments,
        notes: Vec::new(),
    };
    // A watch that ends the making when its time is up. Without it FFmpeg
    // could run on with no limit: then nothing is made.
    let time_up = Arc::new(AtomicBool::new(began.elapsed() >= limit));
    let stop = Arc::new(AtomicBool::new(false));
    {
        let (time_up, stop, cancel) = (time_up.clone(), stop.clone(), cancel.clone());
        let until = began + limit;
        std::thread::Builder::new()
            .name("ceiling-clock".into())
            .spawn(move || {
                let _said = crate::crash::OnPanic(|| {
                    log::error!("test mode: the ceiling's clock for making clips stopped")
                });
                while !stop.load(Ordering::Relaxed) {
                    if cancel.load(Ordering::Relaxed) {
                        time_up.store(true, Ordering::Relaxed);
                        break;
                    }
                    if Instant::now() >= until {
                        time_up.store(true, Ordering::Relaxed);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            })
            .map_err(|e| format!("no thread to keep the time of making the clips on: {e}"))?;
    }
    for (codec, size) in wanted {
        let load = Load::Video {
            codec: codec.clone(),
            size,
        };
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // (A clip kept from an earlier run is used even when the time is
        // spent: `make_video` looks for it before it makes one.)
        *doing.lock() = format!("Making the {} clip", load.name());
        match make_video(ff, source, dir, &codec, size, &time_up, &has) {
            Ok((path, how)) => {
                made.notes.push(format!("{}: {how}", load.name()));
                made.clips.push((load, path));
            }
            Err(why) => {
                made.notes
                    .push(format!("{}: not made ({why})", load.name()));
                made.unmade.push((load, why));
            }
        }
    }
    let sound = Load::Audio {
        per: ceiling::AUDIO_CHANNELS,
    };
    if !cancel.load(Ordering::Relaxed) {
        *doing.lock() = "Making the sound".into();
        match make_sound(ff, dir, &time_up) {
            Ok(path) => made.clips.push((sound, path)),
            Err(why) => made.unmade.push((sound, why)),
        }
    }
    stop.store(true, Ordering::Relaxed);
    Ok(made)
}

/// A clip half made by a run that is gone is let go after this long.
const STALE_PART: Duration = Duration::from_secs(3600);

/// Remove the ceiling's half-made clips (`ceiling_*.part.*`, any run's)
/// older than `age` from `dir`: a run that was killed leaves them.
fn sweep_parts(dir: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("ceiling_") && name.contains(".part.")) {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a >= age);
        if old && std::fs::remove_file(e.path()).is_ok() {
            log::info!("test mode: removed a half-made clip left by an earlier run: {name}");
        }
    }
}

/// The clip of `codec` at `size` in `dir`: kept from an earlier run when it
/// is there and right, else made from `source`. How it was made, in words.
fn make_video(
    ff: &Ffmpeg,
    source: &Path,
    dir: &Path,
    codec: &str,
    size: Size,
    cancel: &AtomicBool,
    has: &impl Fn(&str) -> bool,
) -> Result<(PathBuf, String), String> {
    let (w, h) = size.dims();
    let good = |p: &Path| {
        assets::check(ff, p, Kind::Video)
            .is_ok_and(|r| r.codec == codec && r.width == w && r.height == h)
    };
    // The decoding comparison's 4K H.264 clip will do.
    let compare = dir.join("compare_4k_h264.mp4");
    if codec == "h264" && size == Size::Uhd && good(&compare) {
        return Ok((compare, "kept from the decoding comparison".into()));
    }
    let Some((ext, secs, choices)) = recipes(codec, has) else {
        return Err(format!(
            "NewQ can't make {} clips to test with",
            ceiling::codec_words(codec)
        ));
    };
    let dest = dir.join(format!("ceiling_{}_{codec}.{ext}", size.slug()));
    if good(&dest) {
        return Ok((dest, "kept from an earlier run".into()));
    }
    if choices.is_empty() {
        return Err(format!(
            "this FFmpeg has no {} encoder",
            ceiling::codec_words(codec)
        ));
    }
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!(
        "ceiling_{}_{codec}.{}.part.{ext}",
        size.slug(),
        std::process::id()
    ));
    let mut last = String::new();
    for args in choices {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let _ = std::fs::remove_file(&tmp);
        let out = output_cancellable(
            ff.command()
                .args(["-y", "-i"])
                .arg(source)
                .args([
                    "-t",
                    &secs.to_string(),
                    "-an",
                    "-vf",
                    &format!("scale={w}:{h}:flags=bicubic,fps=30"),
                ])
                .args(&args)
                .arg(&tmp),
            cancel,
        )
        .map_err(|e| e.to_string())?;
        if out.status.success() && !cancel.load(Ordering::Relaxed) && good(&tmp) {
            std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
            return Ok((dest, format!("made here with {}", args[1])));
        }
        last = String::from_utf8_lossy(&out.stderr)
            .lines()
            .last()
            .unwrap_or("")
            .trim()
            .to_string();
    }
    let _ = std::fs::remove_file(&tmp);
    if cancel.load(Ordering::Relaxed) {
        Err("the time for making the clips ran out".into())
    } else if last.is_empty() {
        Err("FFmpeg couldn't make it".into())
    } else {
        Err(format!("FFmpeg couldn't make it: {last}"))
    }
}

/// A quiet sound of `AUDIO_CHANNELS` channels, ten seconds, a tone in each.
fn make_sound(ff: &Ffmpeg, dir: &Path, cancel: &AtomicBool) -> Result<PathBuf, String> {
    let dest = dir.join(format!("ceiling_sound_{}ch.wav", ceiling::AUDIO_CHANNELS));
    if assets::check(ff, &dest, Kind::Audio).is_ok() {
        return Ok(dest);
    }
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!("ceiling_sound.{}.part.wav", std::process::id()));
    let out = output_cancellable(
        ff.command()
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=10",
                "-ac",
                &ceiling::AUDIO_CHANNELS.to_string(),
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&tmp),
        cancel,
    )
    .map_err(|e| e.to_string())?;
    if out.status.success() && assets::check(ff, &tmp, Kind::Audio).is_ok() {
        std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        Ok(dest)
    } else {
        let _ = std::fs::remove_file(&tmp);
        Err("FFmpeg couldn't make the test sound".into())
    }
}

// ----- Playing -------------------------------------------------------------------

/// The counters at the start of a step's measuring.
#[derive(Clone)]
struct Snap {
    pictures: u64,
    seen_late: u64,
    keeping: crate::media::video::Keeping,
    stalls: u32,
    audio_errors: u64,
    at: Instant,
}

fn shown_sum() -> (u64, u64) {
    crate::render::shown_totals()
        .iter()
        .fold((0, 0), |(p, l), s| {
            (p + u64::from(s.pictures), l + u64::from(s.late))
        })
}

impl Snap {
    fn now(engine: &Engine, at: Instant) -> Snap {
        let (pictures, seen_late) = shown_sum();
        Snap {
            pictures,
            seen_late,
            keeping: engine.keeping(),
            stalls: crate::crumbs::stall_count(),
            audio_errors: crate::media::audio::stream_errors(),
            at,
        }
    }
}

/// The part under way.
pub struct CeilRun {
    pub started: Instant,
    pub folder: PathBuf,
    pub stepper: Stepper,
    clips: Vec<(Load, PathBuf)>,
    /// The cues of each kind of load (as `stepper.results`).
    cues: Vec<Vec<CueId>>,
    /// The cues fired and not stopped.
    playing: Vec<CueId>,
    /// The step the cues are set for.
    set_for: Option<(usize, u32)>,
    snap: Option<Snap>,
    /// While measuring: the longest gap between looks, the sound's most load,
    /// what the engine said.
    gap_ms: f64,
    audio_load: Option<u32>,
    problems: Vec<String>,
    memory_over: bool,
    last_look: Option<Instant>,
    stash: Option<TestStash>,
    stats: Option<StatsLog>,
    events: Option<std::io::BufWriter<std::fs::File>>,
    memory: MemoryWatch,
    stop: bool,
    moments: Vec<Moment>,
    unmade: Vec<(Load, String)>,
    made_notes: Vec<String>,
    notes: Vec<String>,
    hw_decode: bool,
    log_dir: PathBuf,
    /// Seconds the making took.
    prep_secs: f64,
    _awake: crate::awake::KeepAwake,
}

impl CeilRun {
    /// Put the part's show in place and begin the first step.
    pub fn launch(
        prep: CeilPrep,
        made: Made,
        show: &mut Show,
        engine: &mut Engine,
        st: &mut UiState,
    ) -> Result<CeilRun, String> {
        if let Some(why) = refusal(st) {
            return Err(why);
        }
        let folder =
            super::session::run_folder_named(&prep.log_dir, "ceiling", super::session::unix_now());
        std::fs::create_dir_all(&folder).map_err(|e| {
            format!(
                "Can't make the folder for the log files ({}): {e}. Nothing was changed.",
                folder.display()
            )
        })?;
        let users = st.users_show(show).clone();
        // In the order they are stepped through (`ceiling::families`).
        let order = ceiling::families(made.clips.iter().map(|(l, _)| l.clone()).collect());
        let clips: Vec<(Load, PathBuf)> = order
            .iter()
            .filter_map(|l| made.clips.iter().find(|(m, _)| m == l).cloned())
            .collect();
        let (built, cues) = super::plan::build_ceiling(&users, &clips, &prep.displays, &prep.sound);
        let mut notes = built.notes.clone();
        let hw_decode = st.prefs.hw_decode;
        super::session::write_system(
            &folder,
            super::session::system_report(
                engine,
                st,
                &users,
                &[],
                &HashMap::new(),
                &prep.displays,
                &prep.sound,
                false,
            ),
            engine.ff.clone(),
        );
        if prep.displays.is_empty() {
            notes.push(
                "No monitor was ticked to show the test on, so no display window drew it: the steps judged decoding, dropped frames and stalls, not late frames on a monitor."
                    .into(),
            );
        }
        let stash = st.begin_test(show, engine, built.show);
        engine.set_log_tap(true);
        let loads = order;
        // The stepping has what the making left of the time limit.
        let prep_secs = prep.since.elapsed().as_secs_f64();
        let budget = (ceiling::TIME_LIMIT_SECS - prep_secs).max(ceiling::STEP_SECS);
        let stepper = Stepper::timed(loads, 0.0, budget, prep.timing);
        let events = std::fs::File::create(folder.join("events.log"))
            .ok()
            .map(std::io::BufWriter::new);
        let stats = StatsLog::create(
            &folder.join("stats.csv"),
            Duration::from_secs(2),
            prep.log_dir.join("newq.log"),
        )
        .ok();
        let mut run = CeilRun {
            started: Instant::now(),
            folder,
            stepper,
            clips,
            cues,
            playing: Vec::new(),
            set_for: None,
            snap: None,
            gap_ms: 0.0,
            audio_load: None,
            problems: Vec::new(),
            memory_over: false,
            last_look: None,
            stash: Some(stash),
            stats,
            events,
            memory: MemoryWatch::new(),
            stop: false,
            moments: made.moments,
            unmade: made.unmade,
            made_notes: made.notes,
            notes,
            hw_decode,
            log_dir: prep.log_dir,
            prep_secs,
            _awake: crate::awake::KeepAwake::new("NewQ is finding this computer's ceiling"),
        };
        run.log(&format!(
            "Test Mode: finding the ceiling, hardware decoding {} (this computer's setting); {:.0} s of stepping",
            if hw_decode { "on" } else { "off" },
            budget
        ));
        Ok(run)
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn request_stop(&mut self) {
        self.stop = true;
    }

    fn log(&mut self, text: &str) {
        let t = self.started.elapsed().as_secs_f64();
        if let Some(f) = &mut self.events {
            let _ = writeln!(f, "[{t:>9.3}] {text}");
            let _ = f.flush();
        }
        log::info!("test mode: ceiling: {text}");
    }

    /// The step under way in words ("4 layers of 1080p Hap"), for the window.
    pub fn step_words(&self) -> Option<String> {
        let (f, n) = self.stepper.step()?;
        Some(self.stepper.results.get(f)?.load.words(n))
    }

    /// The kinds finished so far, a sentence each.
    pub fn so_far(&self) -> Vec<String> {
        let at = self.stepper.step().map_or(usize::MAX, |s| s.0);
        self.stepper
            .results
            .iter()
            .enumerate()
            .filter(|(i, r)| *i < at && r.end != ceiling::FamilyEnd::NotReached)
            .map(|(_, r)| ceiling::family_sentence(r))
            .collect()
    }

    /// Fire and stop cues so that the step under way plays.
    fn set_cues(&mut self, show: &Show, engine: &mut Engine) {
        let want: Vec<CueId> = match self.stepper.step() {
            Some((f, n)) => self.cues[f].iter().take(n as usize).copied().collect(),
            None => Vec::new(),
        };
        for id in self.playing.clone() {
            if !want.contains(&id) {
                engine.stop_cue(id, 0.0);
            }
        }
        for id in &want {
            // Fired again when it isn't playing any more (its clip failed).
            let alive = engine.active.iter().any(|a| a.cue_id == *id && !a.stopping);
            if !self.playing.contains(id) || !alive {
                engine.fire(show, *id);
            }
        }
        self.playing = want;
        self.set_for = self.stepper.step();
    }

    /// One look. Returns why the part should end, if it should.
    pub(super) fn tick(&mut self, show: &Show, engine: &mut Engine, now: Instant) -> Option<End> {
        let t = now.duration_since(self.started).as_secs_f64();
        if let Some(stats) = &mut self.stats {
            let _ = stats.frame(now, || Inputs {
                playing: engine.active.len(),
                started_total: engine.started_total(),
                layers: engine.picture_layers(),
                late_permille: crate::render::late_frames_permille(),
                audio_permille: engine
                    .audio
                    .device_status(None)
                    .map_or(0, |d| d.load_permille),
                audio_errors: crate::media::audio::stream_errors(),
                previews: crate::stats::Previews::now(),
            });
        }
        if self.stop {
            self.stepper.stop(t);
            return Some(End::Stopped);
        }
        if self.stepper.step() != self.set_for {
            self.set_cues(show, engine);
            // Nothing of the step before is this step's.
            self.snap = None;
            self.problems.clear();
            self.memory_over = false;
            self.gap_ms = 0.0;
            self.audio_load = None;
            let words = self.step_words().unwrap_or_default();
            self.log(&format!("step: {words}"));
            // What the engine said before this step is not this step's.
            let _ = engine.take_problems();
        }
        let Some((f, n)) = self.stepper.step() else {
            return Some(End::Finished);
        };
        let gap = self.last_look.map_or(0.0, |l| {
            now.saturating_duration_since(l).as_secs_f64() * 1000.0
        });
        self.last_look = Some(now);
        let ids: Vec<CueId> = self.cues[f].iter().take(n as usize).copied().collect();
        let ready = engine.playing_of(&ids) == ids.len();
        let look = self.stepper.look(t, ready);
        if matches!(look, Look::Measuring | Look::Judge) && self.snap.is_none() && ready {
            if look == Look::Measuring {
                self.snap = Some(Snap::now(engine, now));
                engine.restart_worst_lag();
                self.gap_ms = 0.0;
                self.audio_load = None;
                self.problems.clear();
                self.memory_over = false;
            }
        } else if self.snap.is_some() {
            self.gap_ms = self.gap_ms.max(gap);
            if let Some(l) = engine.audio.device_status(None).map(|d| d.load_permille) {
                self.audio_load = Some(self.audio_load.unwrap_or(0).max(l));
            }
        }
        self.problems.extend(engine.take_problems());
        if self.memory.over(now).is_some() {
            self.memory_over = true;
        }
        let stats = self.stats_now(engine, now, ready, t);
        let early = self
            .snap
            .as_ref()
            .is_some_and(|s| now.duration_since(s.at).as_secs_f64() >= ceiling::EARLY_AFTER)
            && ceiling::clearly_failing(&stats);
        if look == Look::Judge || early || (!ready && !self.problems.is_empty()) {
            let audio = self.stepper.results[f].load.is_audio();
            let verdict = ceiling::judge(&stats, audio);
            self.log(&format!(
                "judged {}: {}",
                self.stepper.results[f].load.words(n),
                if verdict.passed {
                    format!("kept up{}", verdict.aside())
                } else {
                    verdict.why()
                }
            ));
            self.stepper.judged(t, verdict);
            self.snap = None;
            if self.stepper.over() {
                return Some(End::Finished);
            }
        }
        None
    }

    /// The step's numbers so far.
    fn stats_now(&self, engine: &Engine, now: Instant, ready: bool, t: f64) -> StepStats {
        let began = self.stepper.began().unwrap_or(t);
        let ready_secs = match self.stepper.measuring_since() {
            Some(m) => m - ceiling::SETTLE - began,
            None => t - began,
        };
        let mut s = StepStats {
            ready: ready || self.stepper.measuring_since().is_some(),
            ready_secs: ready_secs.max(0.0),
            problems: self.problems.clone(),
            memory_over: self.memory_over,
            cut_short: self.stepper.out_of_time(t),
            ..StepStats::default()
        };
        if let Some(snap) = &self.snap {
            let (pictures, late) = shown_sum();
            let k = engine.keeping().since(&snap.keeping);
            s.measured_secs = now.duration_since(snap.at).as_secs_f64();
            s.pictures = pictures.saturating_sub(snap.pictures);
            s.seen_late = late.saturating_sub(snap.seen_late);
            s.frames_shown = k.shown;
            s.frames_dropped = k.dropped;
            s.looks = k.looks;
            s.behind = k.behind;
            s.worst_lag_ms = k.worst_lag * 1000.0;
            s.stalls = crate::crumbs::stall_count().saturating_sub(snap.stalls);
            s.longest_gap_ms = self.gap_ms;
            s.audio_errors = crate::media::audio::stream_errors().saturating_sub(snap.audio_errors);
            s.audio_load = self.audio_load;
        }
        s
    }

    /// End: stop, put the show back, write the files and say what was found.
    pub(super) fn finish(
        mut self,
        end: End,
        show: &mut Show,
        engine: &mut Engine,
        st: &mut UiState,
    ) -> Done {
        engine.stop_all(0.0);
        if let Some(stash) = self.stash.take() {
            st.end_test(show, engine, stash);
        }
        engine.set_log_tap(false);
        if end != End::Finished {
            let t = self.started.elapsed().as_secs_f64();
            self.stepper.stop(t);
        }
        let results = self.stepper.results.clone();
        let headline = ceiling::headline(&results);
        let mut notes = self.notes.clone();
        for (load, why) in &self.unmade {
            notes.push(format!("{} wasn't measured: {why}.", capital(&load.name())));
        }
        notes.push(format!(
            "Hardware decoding was {}, as this computer's setting has it ({}).",
            if self.hw_decode { "on" } else { "off" },
            crate::ui::DECODING.path()
        ));
        if self.clips.iter().any(|(l, _)| {
            matches!(
                l,
                Load::Video {
                    size: Size::Uhd,
                    ..
                }
            )
        }) {
            notes.push(
                "Each layer plays the same clip and fills the display; a 4K clip on a smaller display is decoded at 4K and then scaled down to it, as a show's would be. Different clips would read more from the disk."
                    .into(),
            );
        }
        let mut findings = ceiling::findings(&results, &notes);
        findings.extend(ceiling::margin(&self.moments, &results));
        match &end {
            End::Failed(why) => findings.push(Finding {
                severity: Severity::Problem,
                text: format!("The ceiling part could not go on: {why}."),
            }),
            End::Stopped | End::Quit => findings.push(Finding {
                severity: Severity::Note,
                text: "It was stopped before every kind of load was measured.".into(),
            }),
            End::Finished => {}
        }
        let lines: Vec<String> = results.iter().map(ceiling::family_sentence).collect();
        let report = self.report(&end, &headline, &findings, &results);
        let _ = std::fs::write(self.folder.join("report.txt"), &report);
        let _ = std::fs::write(
            self.folder.join("ceiling.csv"),
            ceiling::csv(&results, &self.stepper.steps),
        );
        self.log(&format!("ended: {headline}"));
        if let Some(f) = &mut self.events {
            let _ = f.flush();
        }
        let verdict = Verdict::of(&findings);
        let bundle = super::session::part_bundle(
            st,
            self.folder.clone(),
            self.log_dir.clone(),
            matches!(end, End::Quit),
        );
        Done {
            compare: None,
            ceiling: Some(lines),
            flavour: super::Flavour::Cues,
            full: None,
            network: None,
            parts: Vec::new(),
            computers: Vec::new(),
            bundle,
            level: super::Level::Short,
            verdict,
            headline: match &end {
                End::Failed(why) => format!("The ceiling part could not go on: {why}"),
                _ => headline,
            },
            findings,
            steady: None,
            folder: self.folder.clone(),
            report,
            laps: 0,
            elapsed: self.started.elapsed(),
            ended: end,
        }
    }

    fn report(
        &self,
        end: &End,
        headline: &str,
        findings: &[Finding],
        results: &[FamilyResult],
    ) -> String {
        let mut out = String::new();
        out.push_str(
            "NewQ Test Mode: this computer's ceiling\n=======================================\n",
        );
        out.push_str(&format!("NewQ {}\n", env!("CARGO_PKG_VERSION")));
        out.push_str(&format!(
            "Ended: {} after {} (making the clips took {}; the limit is {} for both).\n",
            match end {
                End::Finished => "it ran its course".to_string(),
                End::Stopped => "stopped by you".to_string(),
                End::Failed(w) => format!("could not go on ({w})"),
                End::Quit => "NewQ was closed".to_string(),
            },
            clock(self.started.elapsed()),
            clock(Duration::from_secs_f64(self.prep_secs)),
            clock(Duration::from_secs_f64(ceiling::TIME_LIMIT_SECS)),
        ));
        out.push_str("Your show was put aside and is back, unchanged.\n\n");
        out.push_str(&format!("Result\n------\n  {headline}\n\n"));
        out.push_str("Each kind of load\n-----------------\n");
        for r in results {
            out.push_str(&format!(
                "  {}: {}\n",
                r.load.name(),
                ceiling::family_sentence(r)
            ));
        }
        out.push_str(&format!(
            "\nHow a step is judged: every layer playing within {:.0} s, then {:.0} s let go by and {:.0} s measured. It fails when more than {}% of a display's new pictures were late, more than {}% of the frames were dropped, decoding was behind in more than {}% of the looks or once by more than {:.0} ms, the main loop stalled (over {:.0} ms), or the sound dropped out. The steps double until one fails, then halve the way back.\n",
            ceiling::READY_LIMIT,
            ceiling::SETTLE,
            ceiling::HOLD,
            ceiling::LATE_PERMILLE as f64 / 10.0,
            ceiling::DROP_PERMILLE as f64 / 10.0,
            ceiling::BEHIND_PERMILLE as f64 / 10.0,
            ceiling::LAG_LIMIT_MS,
            ceiling::GAP_LIMIT_MS,
        ));
        out.push_str("\nWhat it found\n-------------\n");
        for f in findings {
            let mark = match f.severity {
                Severity::Problem => "PROBLEM",
                Severity::Note => "note",
                Severity::Watch => "watch",
            };
            out.push_str(&format!("  [{mark}] {}\n", f.text));
        }
        out.push_str("\nThe clips\n---------\n");
        for n in &self.made_notes {
            out.push_str(&format!("  {n}\n"));
        }
        out.push_str("\nEvery step is a row of ceiling.csv.\n");
        out
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => format!("{}{}", f.to_uppercase(), c.as_str()),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testmode::session::{TestMode, View};

    #[test]
    fn it_is_refused_in_show_mode_and_says_so() {
        let mut st = UiState::default();
        assert_eq!(refusal(&st), None);
        st.show_mode = true;
        assert!(
            refusal(&st).is_some_and(|w| w.starts_with("Not in Show mode")),
            "{:?}",
            refusal(&st)
        );
        // A codec NewQ can't make clips of is said, not guessed at.
        assert!(recipes("weird", &|_| true).is_none());
        let (ext, _, choices) = recipes("hap", &|n| n == "hap").unwrap();
        assert_eq!((ext, choices.len()), ("mov", 1));
        assert!(recipes("hap", &|_| false).unwrap().2.is_empty());
    }

    #[test]
    fn a_hap_clip_is_made_here_once_and_kept() {
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        if !ff.has_encoder("hap") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("newq_ceiling_make_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let never = AtomicBool::new(false);
        let has = |n: &str| ff.has_encoder(n);
        let (path, how) = make_video(&ff, &clip, &dir, "hap", Size::Hd, &never, &has)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(how.starts_with("made here with hap"), "{how}");
        let r = assets::check(&ff, &path, Kind::Video).unwrap();
        assert_eq!((r.codec.as_str(), r.width, r.height), ("hap", 1920, 1080));
        let (again, how) = make_video(&ff, &clip, &dir, "hap", Size::Hd, &never, &has).unwrap();
        assert_eq!(
            (again, how.as_str()),
            (path.clone(), "kept from an earlier run")
        );
        // Kept from an earlier run: used even when the time is spent.
        let spent = AtomicBool::new(true);
        let (kept, how) = make_video(&ff, &clip, &dir, "hap", Size::Hd, &spent, &has).unwrap();
        assert_eq!(
            (kept, how.as_str()),
            (path.clone(), "kept from an earlier run")
        );
        // The whole making with no time left: the kept clip is used, the
        // others are said not made.
        let made = make_all(
            &ff,
            &clip,
            &dir,
            &Show::default(),
            &[],
            &Arc::new(AtomicBool::new(false)),
            &parking_lot::Mutex::new(String::new()),
            Duration::ZERO,
        )
        .unwrap();
        let hap_hd = Load::Video {
            codec: "hap".into(),
            size: Size::Hd,
        };
        assert!(
            made.clips.iter().any(|(l, _)| *l == hap_hd),
            "{:?}",
            made.unmade
        );
        assert!(
            made.unmade
                .iter()
                .any(|(l, why)| l.name() == "4K Hap" && why.contains("ran out")),
            "{:?}",
            made.unmade
        );
        // Cancelled (its time ran out): said, nothing left behind.
        let stopped = AtomicBool::new(true);
        let e = make_video(&ff, &clip, &dir, "hap", Size::Uhd, &stopped, &has).unwrap_err();
        assert!(e.contains("ran out"), "{e}");
        assert!(!dir.join("ceiling_4k_hap.mov").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn half_made_clips_an_earlier_run_left_are_swept_away() {
        let dir = std::env::temp_dir().join(format!("newq_ceiling_sweep_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("ceiling_4k_hap.12345.part.mov");
        let fresh = dir.join("ceiling_4k_hap.67890.part.mov");
        let kept = dir.join("ceiling_4k_hap.mov");
        let other = dir.join("compare_4k_h264.mp4.part");
        for f in [&old, &fresh, &kept, &other] {
            std::fs::write(f, b"x").unwrap();
        }
        let hours_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        for f in [&old, &kept, &other] {
            std::fs::File::options()
                .write(true)
                .open(f)
                .unwrap()
                .set_modified(hours_ago)
                .unwrap();
        }
        sweep_parts(&dir, STALE_PART);
        assert!(!old.exists(), "an old half-made clip is let go");
        assert!(fresh.exists(), "one being made now is left alone");
        assert!(
            kept.exists() && other.exists(),
            "only the ceiling's half-made clips"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One warning from the engine (a clip that failed) belongs to its step:
    /// the next kind's first step is judged on its own, not at once with the
    /// old words.
    #[test]
    fn an_engine_warning_fails_only_its_own_step() {
        let _heavy = super::super::heavy();
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("newq_ceiling_warn_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut show = Show::default();
        let mut engine = Engine::for_tests();
        engine.ff = Some(ff.clone());
        engine.audio = crate::media::audio::AudioOut::silent();
        let mut st = UiState::default();
        let timing = ceiling::Timing {
            ready_limit: 30.0,
            settle: 0.2,
            hold: ceiling::MIN_JUDGED + 0.5,
            most: Some(1),
        };
        let prep = CeilPrep::for_tests(ff, &dir, timing);
        let video = |codec: &str| Load::Video {
            codec: codec.into(),
            size: Size::Hd,
        };
        let made = Made {
            clips: vec![(video("h264"), clip.clone()), (video("hap"), clip)],
            unmade: Vec::new(),
            moments: Vec::new(),
            notes: Vec::new(),
        };
        let mut test = TestMode::default();
        test.launch_ceiling(prep, made, &mut show, &mut engine, &mut st)
            .unwrap();
        let mut last = Instant::now();
        let end = Instant::now() + Duration::from_secs(120);
        let mut warned = false;
        while !matches!(test.view(), View::Done(_)) && Instant::now() < end {
            let now = Instant::now();
            engine.tick(&show, now.duration_since(last).as_secs_f64());
            last = now;
            test.update(&mut show, &mut engine, &mut st);
            // During the first step, once it has begun: a warning.
            if !warned {
                engine.problem("Cue 1: a made-up warning");
                warned = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let View::Done(d) = test.view() else {
            panic!("the ceiling part did not finish");
        };
        let csv = std::fs::read_to_string(d.folder.join("ceiling.csv")).unwrap();
        let rows: Vec<&str> = csv.lines().skip(1).collect();
        assert_eq!(rows.len(), 2, "{csv}");
        assert!(
            rows[0].contains("made-up warning"),
            "the first step's own: {csv}"
        );
        assert!(
            !rows[1].contains("made-up warning"),
            "the next kind's step was judged on the old warning: {csv}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real-time smoke test: two tiny steps (a layer of video, then a
    /// sound) with real FFmpeg through an engine, waited for by condition.
    /// Either verdict of a step is right here (a starved machine may fail
    /// one); what must hold is that both were judged, written, and that the
    /// show came back.
    #[test]
    fn two_tiny_steps_play_with_real_ffmpeg_and_everything_comes_back() {
        let _heavy = super::super::heavy();
        let Some((ff, clip)) = crate::media::test_media("testsrc_10s.mp4") else {
            return;
        };
        let Some((_, sound)) = crate::media::test_media("tone_5s.wav") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("newq_ceiling_smoke_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut show = Show::default();
        let c = show.make_cue(crate::show::CueType::Wait, None, 0);
        show.cues.push(c);
        let before = serde_json::to_string(&show).unwrap();
        let mut engine = Engine::for_tests();
        engine.ff = Some(ff.clone());
        // A paced mixer with no device, as `--self-test` plays.
        engine.audio = crate::media::audio::AudioOut::silent();
        let mut st = UiState::default();
        let timing = ceiling::Timing {
            ready_limit: 30.0,
            settle: 0.5,
            hold: ceiling::MIN_JUDGED + 0.5,
            most: Some(1),
        };
        let prep = CeilPrep::for_tests(ff, &dir, timing);
        let made = Made {
            clips: vec![
                (Load::Audio { per: 2 }, sound),
                (
                    Load::Video {
                        codec: "h264".into(),
                        size: Size::Hd,
                    },
                    clip,
                ),
            ],
            unmade: vec![(
                Load::Video {
                    codec: "hap".into(),
                    size: Size::Uhd,
                },
                "this FFmpeg has no Hap encoder".into(),
            )],
            moments: Vec::new(),
            notes: Vec::new(),
        };
        let mut test = TestMode::default();
        test.launch_ceiling(prep, made, &mut show, &mut engine, &mut st)
            .unwrap();
        assert!(st.test_locked);
        assert_eq!(
            test.ceiling_run().and_then(|r| r.step_words()).as_deref(),
            Some("1 layer of 1080p H.264"),
            "video first, sound last"
        );
        let mut last = Instant::now();
        let end = Instant::now() + Duration::from_secs(180);
        while !matches!(test.view(), View::Done(_)) && Instant::now() < end {
            let now = Instant::now();
            engine.tick(&show, now.duration_since(last).as_secs_f64());
            last = now;
            test.update(&mut show, &mut engine, &mut st);
            std::thread::sleep(Duration::from_millis(10));
        }
        let View::Done(d) = test.view() else {
            panic!("the ceiling part did not finish");
        };
        assert!(!st.test_locked);
        assert_eq!(serde_json::to_string(&show).unwrap(), before);
        assert_eq!(d.ended, End::Finished, "{}", d.report);
        let lines = d.ceiling.as_ref().expect("the ceiling's lines");
        assert_eq!(lines.len(), 2, "{lines:?}");
        let csv = std::fs::read_to_string(d.folder.join("ceiling.csv")).unwrap();
        eprintln!("{csv}");
        let rows: Vec<&str> = csv.lines().skip(1).collect();
        assert_eq!(rows.len(), 2, "{csv}");
        assert!(rows[0].starts_with("1080p-h264,1,") && rows[1].starts_with("audio-2ch,1,2,"));
        // A step that kept up, failed, or (a look late on a busy machine
        // left it measured too briefly) wasn't judged: each is legitimate.
        for row in &rows {
            assert!(
                row.contains(",kept up,") || row.contains(",failed,") || row.contains(",unjudged,"),
                "a step neither kept up, failed nor went unjudged: {row}"
            );
        }
        // A step that kept up showed frames; one that failed says why.
        let video = rows[0];
        if video.contains(",kept up,") {
            let shown: u64 = video.split(',').nth(10).unwrap().parse().unwrap();
            assert!(shown > 0, "{video}");
        }
        for f in ["report.txt", "events.log", "system.txt", "stats.csv"] {
            assert!(d.folder.join(f).exists(), "{f} missing");
        }
        assert!(
            d.report
                .contains("4K Hap wasn't measured: this FFmpeg has no Hap encoder.")
        );
        assert!(
            d.report.contains("Hardware decoding was off"),
            "{}",
            d.report
        );
        // The show has no video and no sound: nothing to compare, nothing wrong.
        assert!(!d.report.contains("heaviest moment"), "{}", d.report);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
