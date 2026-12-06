//! The cue list's small pictures: a thumbnail of a video or image cue's file
//! and a mini waveform of an audio cue's, in a column that can be hidden
//! (`Prefs::hide_cue_media`, Settings ▸ Interface).
//!
//! They are made by FFmpeg on one worker thread of their own, never on the
//! thread that runs the show, from the rows in sight only: the queue holds the
//! latest few asked for, so scrolling past a thousand cues makes no more than
//! those. What is made is kept in a cache of bounded size (the least recently
//! drawn let go first), and each window keeps the textures it uploaded in a
//! bounded cache of its own (a pop-out has its own egui context). Nothing new
//! is started in Show mode: what is already made is shown, the rest keep
//! their type's icon. A new texture is uploaded only when the preview
//! governor lets the previews draw (`PreviewId::Other("cue pictures", 0)`),
//! two a frame at most.

use crate::media::ffmpeg::Ffmpeg;
use crate::show::{Cue, CueKind};
use egui::{Color32, ColorImage, TextureHandle, TextureOptions};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A thumbnail's size in pixels (drawn smaller, so it stays sharp on a
/// high-density screen).
pub const THUMB_W: usize = 96;
pub const THUMB_H: usize = 54;
/// How many slices a mini waveform has.
pub const WAVE_PEAKS: usize = 48;
/// How many thumbnails and waveforms are kept, and how many textures a window keeps.
const KEEP: usize = 400;
const KEEP_TEXTURES: usize = 160;
/// How many requests wait at most; older ones are dropped (and asked again
/// when their rows come back into sight).
const QUEUE: usize = 24;
/// How many new textures a window uploads in one frame.
const UPLOADS_PER_FRAME: usize = 2;
/// How long FFmpeg may take over one picture.
const LIMIT: Duration = Duration::from_secs(15);

/// What a cue's row shows in the column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A frame of a video (a second in), or an image.
    Picture { still: bool },
    /// The sound's loudness over its length.
    Wave,
}

/// What the column shows for a cue.
pub enum Look {
    Picture(TextureHandle),
    Wave(Arc<[f32]>),
    /// With the worker: being made, or waiting for its turn there.
    Waiting,
    /// Held back by the preview governor (not started or not uploaded yet):
    /// drawn again when the previews are due, not while they are paused.
    Held,
    /// Nothing to show (no file, not that kind of cue, or it couldn't be read).
    Nothing,
}

/// What the preview governor allows the column now (`PreviewId::Other("cue
/// pictures", 0)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Budget {
    /// Previews may draw: start and upload.
    Draw,
    /// Not due yet: again after this long.
    Later(Duration),
    /// Paused to protect the displays: nothing new, no repaints asked.
    Paused,
}

impl Budget {
    pub fn of(b: crate::preview_pace::PreviewBudget) -> Budget {
        if b.paused {
            Budget::Paused
        } else if b.draw {
            Budget::Draw
        } else {
            Budget::Later(b.every.max(Duration::from_millis(16)))
        }
    }
}

/// The kind of picture a cue's row gets, and its file. None for cues with none.
pub fn wanted(c: &Cue) -> Option<(Kind, &Path)> {
    let (kind, m) = match &c.kind {
        CueKind::Video(m) => (Kind::Picture { still: false }, m),
        CueKind::Image(m) => (Kind::Picture { still: true }, m),
        CueKind::Audio(m) => (Kind::Wave, m),
        _ => return None,
    };
    // An image sequence's file is a pattern, not a file.
    if m.file.as_os_str().is_empty() || m.sequence_here().is_some() {
        return None;
    }
    Some((kind, m.file.as_path()))
}

type Key = (PathBuf, Kind);

enum Made {
    /// The picture and its number: each picture made has a new one, so a
    /// window's texture of an older picture of the same file is never shown.
    Picture(Arc<ColorImage>, u64),
    Wave(Arc<[f32]>),
    /// Couldn't be made. With a time: no such file here yet, tried again
    /// after `RETRY`, never every frame. None: FFmpeg couldn't read it, or
    /// took too long; not tried again until the file is forgotten (`forget`).
    Failed(Option<Instant>),
}

/// How long a picture that couldn't be made waits before it is tried again.
const RETRY: Duration = Duration::from_secs(30);

struct Entry {
    made: Option<Made>,
    used: u64,
}

struct Job {
    key: Key,
    file: PathBuf,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
    /// For the tests: the worker stops as if it had died.
    #[cfg(test)]
    die: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    done: Mutex<Vec<(Key, Made)>>,
    /// The worker is running (cleared if it stops, so the next request
    /// starts another).
    alive: AtomicBool,
}

/// Each picture's number (`Made::Picture`).
static PICTURES: AtomicU64 = AtomicU64::new(0);

/// The cue list's pictures and waveforms (in `UiState`).
pub struct CueMedia {
    entries: HashMap<Key, Entry>,
    shared: Arc<Shared>,
    clock: u64,
    /// The FFmpeg the worker was started with, to start it again.
    ff: Option<Ffmpeg>,
    /// Whether work may be started at all (off in tests unless one turns it on,
    /// so the other tests don't run FFmpeg for every cue list they draw).
    pub enabled: bool,
}

// Not derived: `enabled` is on outside the tests.
#[allow(clippy::derivable_impls)]
impl Default for CueMedia {
    fn default() -> Self {
        CueMedia {
            entries: HashMap::new(),
            shared: Arc::default(),
            clock: 0,
            ff: None,
            enabled: cfg!(not(test)),
        }
    }
}

impl Drop for CueMedia {
    fn drop(&mut self) {
        if let Ok(mut q) = self.shared.queue.lock() {
            q.closed = true;
            q.jobs.clear();
        }
        self.shared.wake.notify_all();
    }
}

/// The textures one window has uploaded, by key, with when each was last drawn.
#[derive(Clone, Default)]
struct Textures {
    /// By the file and the picture made of it (a file made again is a new one).
    held: HashMap<(Key, u64), (TextureHandle, u64)>,
    frame: u64,
    uploaded: usize,
}

impl CueMedia {
    /// Take what the worker has finished. Each frame, before the list is drawn.
    pub fn poll(&mut self) {
        let done = match self.shared.done.lock() {
            Ok(mut d) => std::mem::take(&mut *d),
            Err(_) => return,
        };
        for (key, made) in done {
            // One forgotten (or let go) since it was asked for isn't kept.
            let Some(e) = self.entries.get_mut(&key).filter(|e| e.made.is_none()) else {
                continue;
            };
            self.clock += 1;
            e.made = Some(made);
            e.used = self.clock;
        }
        self.trim();
        // A worker that stopped with work waiting: another is started.
        let waiting = self.shared.queue.lock().is_ok_and(|q| !q.jobs.is_empty());
        if waiting && !self.shared.alive.load(Ordering::SeqCst) {
            self.start_worker();
        }
    }

    /// How many thumbnails and waveforms are kept (for the tests).
    #[cfg(test)]
    pub fn kept(&self) -> usize {
        self.entries.len()
    }

    /// Let go of the least recently drawn beyond `KEEP`.
    fn trim(&mut self) {
        while self.entries.len() > KEEP {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    /// Forget a file so its picture is made again (it was replaced or relinked).
    pub fn forget(&mut self, path: &Path) {
        self.entries.retain(|(p, _), _| p != path);
    }

    /// What cue `c`'s row shows. `may_start`: a new picture may be asked for
    /// at all (not in Show mode, previews on); `budget`: what the governor
    /// allows now (start and upload only on `Budget::Draw`).
    pub fn look(
        &mut self,
        ctx: &egui::Context,
        ff: Option<&Ffmpeg>,
        c: &Cue,
        may_start: bool,
        budget: Budget,
    ) -> Look {
        let Some((kind, path)) = wanted(c) else {
            return Look::Nothing;
        };
        let key: Key = (path.to_path_buf(), kind);
        self.clock += 1;
        let clock = self.clock;
        // One that failed a while ago is tried again (its file may be here now).
        if let Some(Entry {
            made: Some(Made::Failed(Some(at))),
            ..
        }) = self.entries.get(&key)
            && at.elapsed() >= RETRY
            && may_start
        {
            self.entries.remove(&key);
        }
        match self.entries.get_mut(&key) {
            Some(e) => {
                e.used = clock;
                match &e.made {
                    None => Look::Waiting,
                    Some(Made::Failed(_)) => Look::Nothing,
                    Some(Made::Wave(w)) => Look::Wave(w.clone()),
                    Some(Made::Picture(img, n)) => {
                        texture(ctx, &key, img, *n, budget == Budget::Draw)
                    }
                }
            }
            None => {
                if !(may_start && self.enabled) {
                    return Look::Nothing;
                }
                if budget != Budget::Draw {
                    return Look::Held;
                }
                let Some(ff) = ff else {
                    return Look::Nothing;
                };
                // In a show network, the store's copy once it is here (asked
                // again after `RETRY` while it isn't): never a partial file
                // (R20). Whether it is a file is looked at by the worker, not
                // here: a drive that is gone can take a while to answer.
                let file = match crate::net::media::local_path(path) {
                    crate::net::media::Local::Here(f) => f,
                    _ => {
                        self.clock += 1;
                        self.entries.insert(
                            key,
                            Entry {
                                made: Some(Made::Failed(Some(Instant::now()))),
                                used: self.clock,
                            },
                        );
                        return Look::Nothing;
                    }
                };
                self.ask(ff, key, file);
                Look::Waiting
            }
        }
    }

    /// Show mode, or the previews paused: what waits in the queue is let go (what is being made now
    /// finishes), and nothing new is started until it ends.
    pub fn hold(&mut self) {
        let dropped: Vec<Key> = match self.shared.queue.lock() {
            Ok(mut q) if !q.jobs.is_empty() => q.jobs.drain(..).map(|j| j.key).collect(),
            _ => return,
        };
        for k in dropped {
            self.entries.remove(&k);
        }
    }

    /// Put a job at the front of the queue (the rows in sight now come first),
    /// starting the worker if need be.
    fn ask(&mut self, ff: &Ffmpeg, key: Key, file: PathBuf) {
        let dropped = {
            let Ok(mut q) = self.shared.queue.lock() else {
                return;
            };
            q.jobs.push_front(Job {
                key: key.clone(),
                file,
            });
            let mut dropped = Vec::new();
            while q.jobs.len() > QUEUE {
                if let Some(j) = q.jobs.pop_back() {
                    dropped.push(j.key);
                }
            }
            dropped
        };
        for k in dropped {
            // Asked again when its row is drawn again.
            self.entries.remove(&k);
        }
        self.clock += 1;
        self.entries.insert(
            key,
            Entry {
                made: None,
                used: self.clock,
            },
        );
        self.shared.wake.notify_one();
        if self.ff.is_none() {
            self.ff = Some(ff.clone());
        }
        if !self.shared.alive.load(Ordering::SeqCst) {
            self.start_worker();
        }
    }

    /// Start the worker (none is running).
    fn start_worker(&mut self) {
        let Some(ff) = self.ff.clone() else {
            return;
        };
        if self.shared.alive.swap(true, Ordering::SeqCst) {
            return;
        }
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("cue-pictures".into())
            .spawn(move || work(&shared, &ff));
        if let Err(e) = spawned {
            // Tried again at the next request or poll.
            self.shared.alive.store(false, Ordering::SeqCst);
            log::warn!("could not start making the cue list's pictures: {e}");
        }
    }
}

/// Clears `Shared::alive` however the worker ends.
struct Alive<'a>(&'a AtomicBool);

impl Drop for Alive<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The worker: one job at a time, newest first, until the cache is dropped.
fn work(shared: &Shared, ff: &Ffmpeg) {
    // However it ends (a panic too, said as `crash::OnPanic` says it), the
    // next request or poll starts another.
    let _alive = Alive(&shared.alive);
    let _said = crate::crash::OnPanic(|| log::warn!("the cue list's pictures stopped"));
    loop {
        let job = {
            let Ok(mut q) = shared.queue.lock() else {
                return;
            };
            loop {
                if q.closed {
                    return;
                }
                #[cfg(test)]
                if std::mem::take(&mut q.die) {
                    return;
                }
                if let Some(j) = q.jobs.pop_front() {
                    break j;
                }
                q = match shared.wake.wait(q) {
                    Ok(q) => q,
                    Err(_) => return,
                };
            }
        };
        let made =
            crate::crash::survive("cue pictures", || make(ff, &job)).unwrap_or(Made::Failed(None));
        if let Ok(mut d) = shared.done.lock() {
            d.push((job.key, made));
        }
    }
}

fn make(ff: &Ffmpeg, job: &Job) -> Made {
    if !job.file.is_file() {
        // Perhaps here later (copied in, a drive plugged back).
        return Made::Failed(Some(Instant::now()));
    }
    let made = match job.key.1 {
        Kind::Picture { still } => thumbnail(ff, &job.file, still)
            .map(|img| Made::Picture(Arc::new(img), PICTURES.fetch_add(1, Ordering::Relaxed))),
        Kind::Wave => wave(ff, &job.file, LIMIT).map(|w| Made::Wave(w.into())),
    };
    // Unreadable, or too slow: not run again for it until it is forgotten.
    made.unwrap_or(Made::Failed(None))
}

/// How many samples a second the sound is read at (as `waveform` does).
const WAVE_RATE: usize = 4000;
/// How many samples each coarse peak covers while reading.
const PER_PEAK: usize = 100;

/// `file`'s sound in `WAVE_PEAKS` slices (`slices`), read by FFmpeg within
/// `limit`: a file or a share that hangs is given up (FFmpeg killed) and the
/// worker goes on to the next.
fn wave(ff: &Ffmpeg, file: &Path, limit: Duration) -> Option<Vec<f32>> {
    use std::io::Read;
    let deadline = Instant::now() + limit;
    let mut cmd = ff.command();
    cmd.arg("-i").arg(file).args([
        "-map",
        "0:a:0",
        "-vn",
        "-sn",
        "-dn",
        "-ac",
        "1",
        "-ar",
        &WAVE_RATE.to_string(),
        "-f",
        "f32le",
        "pipe:1",
    ]);
    // Its complaints aren't wanted, and unread they could fill the pipe.
    cmd.stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().ok()?;
    crate::reaper::watch(&child);
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut peaks = Vec::new();
        let (mut loudest, mut count) = (0.0f32, 0);
        let mut buf = vec![0u8; 16 * 1024];
        let mut leftover: Vec<u8> = Vec::new();
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            leftover.extend_from_slice(&buf[..n]);
            let whole = leftover.len() / 4 * 4;
            for chunk in leftover[..whole].as_chunks::<4>().0 {
                let s = f32::from_le_bytes(*chunk);
                loudest = loudest.max(s.abs().min(1.0));
                count += 1;
                if count == PER_PEAK {
                    peaks.push(loudest);
                    (loudest, count) = (0.0, 0);
                }
            }
            leftover.drain(..whole);
        }
        if count > 0 {
            peaks.push(loudest);
        }
        let _ = tx.send(peaks);
    });
    loop {
        // The limit first: past it, nothing that came is used.
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        match child.try_wait() {
            // A decode that failed part way gives nothing, not half a shape.
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    // What it wrote, waited for only a little past the limit (on Windows
    // another process can hold the pipe open).
    let rest = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_secs(2));
    let peaks = rx.recv_timeout(rest).ok()?;
    (!peaks.is_empty()).then(|| slices(&peaks))
}

/// `peaks` in `WAVE_PEAKS` slices, each its loudest, scaled so the loudest
/// is 1 (a quiet file still shows its shape).
pub fn slices(peaks: &[f32]) -> Vec<f32> {
    if peaks.is_empty() {
        return Vec::new();
    }
    let n = peaks.len();
    let out: Vec<f32> = (0..WAVE_PEAKS)
        .map(|i| {
            let a = i * n / WAVE_PEAKS;
            let b = ((i + 1) * n / WAVE_PEAKS).max(a + 1).min(n);
            peaks[a.min(n - 1)..b].iter().copied().fold(0.0, f32::max)
        })
        .collect();
    let loudest = out.iter().copied().fold(0.0, f32::max);
    if loudest <= 1e-4 {
        return out;
    }
    out.iter().map(|p| p / loudest).collect()
}

/// A small picture of `file`: its frame a second in (the first, for a still
/// or a shorter clip), fitted into `THUMB_W` × `THUMB_H` with clear bars.
fn thumbnail(ff: &Ffmpeg, file: &Path, still: bool) -> Option<ColorImage> {
    let filter = format!(
        "scale={THUMB_W}:{THUMB_H}:force_original_aspect_ratio=decrease,format=rgba,\
         pad={THUMB_W}:{THUMB_H}:(ow-iw)/2:(oh-ih)/2:color=black@0"
    );
    let seeks: &[Option<&str>] = if still { &[None] } else { &[Some("1"), None] };
    let never = std::sync::atomic::AtomicBool::new(false);
    for seek in seeks {
        let mut cmd = ff.command();
        if let Some(s) = seek {
            cmd.args(["-ss", s]);
        }
        cmd.arg("-i").arg(file).args([
            "-frames:v",
            "1",
            "-an",
            "-vf",
            &filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-",
        ]);
        let out =
            crate::media::ffmpeg::output_until(&mut cmd, &never, Some(Instant::now() + LIMIT))
                .ok()?;
        if out.stdout.len() == THUMB_W * THUMB_H * 4 {
            return Some(ColorImage::from_rgba_unmultiplied(
                [THUMB_W, THUMB_H],
                &out.stdout,
            ));
        }
    }
    None
}

/// The window's texture of `img`, uploading it if the window hasn't one and
/// may upload now.
fn texture(
    ctx: &egui::Context,
    key: &Key,
    img: &Arc<ColorImage>,
    number: u64,
    may_upload: bool,
) -> Look {
    let id = egui::Id::new("cue_media_textures");
    let frame = ctx.cumulative_frame_nr();
    // Not uploaded inside `data_mut`: that holds the context, which uploading takes too.
    let (held, may) = ctx.data_mut(|d| {
        let t = d.get_temp_mut_or_default::<Textures>(id);
        if t.frame != frame {
            t.frame = frame;
            t.uploaded = 0;
        }
        if let Some((tex, used)) = t.held.get_mut(&(key.clone(), number)) {
            *used = frame;
            return (Some(tex.clone()), false);
        }
        let may = may_upload && t.uploaded < UPLOADS_PER_FRAME;
        if may {
            t.uploaded += 1;
        }
        (None, may)
    });
    if let Some(tex) = held {
        return Look::Picture(tex);
    }
    if !may {
        // Held back: by the governor, or more than a frame takes. The caller
        // asks for the repaint the governor allows.
        return Look::Held;
    }
    let tex = ctx.load_texture(
        format!("cue picture {}", key.0.display()),
        (**img).clone(),
        TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| {
        let t = d.get_temp_mut_or_default::<Textures>(id);
        // The window's older picture of the same file goes.
        t.held.retain(|(k, _), _| k != key);
        t.held.insert((key.clone(), number), (tex.clone(), frame));
        while t.held.len() > KEEP_TEXTURES {
            let Some(oldest) = t
                .held
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            t.held.remove(&oldest);
        }
    });
    Look::Picture(tex)
}

/// Paint a mini waveform into `rect`: a bar per slice, mirrored about the middle.
pub fn paint_wave(painter: &egui::Painter, rect: egui::Rect, peaks: &[f32], color: Color32) {
    if peaks.is_empty() {
        return;
    }
    // Every other slice when they would be closer than two points apart.
    let step = (2.0 * peaks.len() as f32 / rect.width()).ceil().max(1.0) as usize;
    let n = peaks.len().div_ceil(step);
    let w = rect.width() / n as f32;
    let mid = rect.center().y;
    let half = rect.height() / 2.0;
    painter.hline(
        rect.x_range(),
        mid,
        egui::Stroke::new(1.0, color.gamma_multiply(0.4)),
    );
    for (k, chunk) in peaks.chunks(step).enumerate() {
        let p = chunk.iter().copied().fold(0.0, f32::max);
        let h = (p.clamp(0.0, 1.0) * half * 0.9).max(0.5);
        let x = rect.left() + (k as f32 + 0.5) * w;
        painter.line_segment(
            [egui::pos2(x, mid - h), egui::pos2(x, mid + h)],
            egui::Stroke::new((w * 0.55).max(1.0), color),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `Ffmpeg` that is never run (for the tests of the queue).
    fn never_run() -> Ffmpeg {
        Ffmpeg {
            ffmpeg: PathBuf::from("/nowhere/ffmpeg"),
            ffprobe: PathBuf::from("/nowhere/ffprobe"),
        }
    }

    #[test]
    fn a_mini_waveform_has_its_slices_and_its_loudest_is_one() {
        // Loud in the first half, quiet in the second.
        let peaks: Vec<f32> = (0..400).map(|i| if i < 200 { 0.5 } else { 0.05 }).collect();
        let m = slices(&peaks);
        assert_eq!(m.len(), WAVE_PEAKS);
        assert!((m[0] - 1.0).abs() < 1e-6);
        assert!(m[WAVE_PEAKS - 1] < 0.2);
        // Fewer peaks than slices: each slice still has one.
        assert_eq!(slices(&[0.2, 0.4]).len(), WAVE_PEAKS);
        assert!(slices(&[0.0; 100]).iter().all(|p| *p == 0.0));
        assert!(slices(&[]).is_empty());
    }

    /// FFmpeg, or None (the test skips) unless `NEWQ_REQUIRE_MEDIA` is set.
    fn ffmpeg() -> Option<Ffmpeg> {
        let ff = Ffmpeg::locate();
        if ff.is_none() && std::env::var_os("NEWQ_REQUIRE_MEDIA").is_some() {
            panic!("NEWQ_REQUIRE_MEDIA is set but FFmpeg wasn't found");
        }
        ff
    }

    fn media_file(file: &str) -> Option<PathBuf> {
        let path = std::env::current_dir()
            .unwrap()
            .join("test_media")
            .join(file);
        if !path.is_file() {
            assert!(
                std::env::var_os("NEWQ_REQUIRE_MEDIA").is_none(),
                "{} is missing",
                path.display()
            );
            return None;
        }
        Some(path)
    }

    fn cue(ty: crate::show::CueType, file: &str) -> Cue {
        let path = std::env::current_dir()
            .unwrap()
            .join("test_media")
            .join(file);
        crate::show::Show::default().make_cue(ty, Some(path), 0)
    }

    #[test]
    fn reading_a_sound_is_given_up_at_its_limit() {
        let (Some(ff), Some(tone)) = (ffmpeg(), media_file("tone_5s.wav")) else {
            return;
        };
        // No time at all: FFmpeg is stopped and nothing comes back.
        assert_eq!(wave(&ff, &tone, Duration::ZERO), None);
        // Time enough: a steady tone, loud all through.
        let w = wave(&ff, &tone, LIMIT).expect("read");
        assert_eq!(w.len(), WAVE_PEAKS);
        assert!(w.iter().all(|p| *p > 0.5), "{w:?}");
    }

    #[test]
    fn video_image_and_audio_cues_get_their_pictures_off_the_ui_thread() {
        use crate::show::CueType;
        let Some(ff) = ffmpeg() else {
            return;
        };
        for f in [
            "testsrc_10s.mp4",
            "color_red.png",
            "smpte_8s.mp4",
            "tone_5s.wav",
        ] {
            if media_file(f).is_none() {
                return;
            }
        }
        let cues = [
            (cue(CueType::Video, "testsrc_10s.mp4"), "picture"),
            (cue(CueType::Image, "color_red.png"), "picture"),
            (cue(CueType::Video, "smpte_8s.mp4"), "picture"),
            (cue(CueType::Audio, "tone_5s.wav"), "wave"),
        ];
        let ctx = egui::Context::default();
        let mut media = CueMedia::default();
        media.enabled = true;
        // In Show mode nothing new is started.
        for (c, _) in &cues {
            assert!(matches!(
                media.look(&ctx, Some(&ff), c, false, Budget::Draw),
                Look::Nothing
            ));
        }
        assert_eq!(media.kept(), 0, "nothing asked for in Show mode");
        // Out of it, each is asked for once and comes back in its own time,
        // a few uploaded a frame: frames go on until all are.
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut got: Vec<Option<&str>> = vec![None; cues.len()];
        while got.iter().any(Option::is_none) {
            assert!(Instant::now() < deadline, "not made: {got:?}");
            let mut o = ctx.run_ui(egui::RawInput::default(), |_| {});
            o.textures_delta.clear();
            media.poll();
            for (k, (c, _)) in cues.iter().enumerate() {
                match media.look(&ctx, Some(&ff), c, true, Budget::Draw) {
                    Look::Picture(tex) => {
                        assert_eq!(tex.size(), [THUMB_W, THUMB_H]);
                        got[k] = Some("picture");
                    }
                    Look::Wave(w) => {
                        assert_eq!(w.len(), WAVE_PEAKS);
                        assert!(w.iter().all(|p| *p > 0.5), "{w:?}");
                        got[k] = Some("wave");
                    }
                    Look::Waiting | Look::Held => {}
                    Look::Nothing => panic!("{} could not be read", c.name),
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let want: Vec<Option<&str>> = cues.iter().map(|(_, w)| Some(*w)).collect();
        assert_eq!(got, want);
        // The red still is red in the middle.
        let still = (
            cues[1].0.kind.file_media().unwrap().file.clone(),
            Kind::Picture { still: true },
        );
        match media.entries.get(&still).and_then(|e| e.made.as_ref()) {
            Some(Made::Picture(img, _)) => {
                let p = img.pixels[THUMB_W * THUMB_H / 2 + THUMB_W / 2];
                assert!(p.r() > 200 && p.g() < 40 && p.b() < 40, "{p:?}");
            }
            _ => panic!("the still's picture is kept"),
        }
        // A file replaced is made again, and its new picture replaces the
        // window's old one.
        let video = &cues[0].0;
        let file = video.kind.file_media().unwrap().file.clone();
        let Look::Picture(old) = media.look(&ctx, Some(&ff), video, true, Budget::Draw) else {
            panic!("drawn")
        };
        media.forget(&file);
        assert!(matches!(
            media.look(&ctx, Some(&ff), video, true, Budget::Draw),
            Look::Waiting
        ));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(Instant::now() < deadline, "not made again");
            let mut o = ctx.run_ui(egui::RawInput::default(), |_| {});
            o.textures_delta.clear();
            media.poll();
            if let Look::Picture(new) = media.look(&ctx, Some(&ff), video, true, Budget::Draw) {
                assert_ne!(new.id(), old.id(), "the new picture, not the old texture");
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn show_mode_lets_the_waiting_requests_go() {
        let ff = never_run();
        let mut media = CueMedia::default();
        // Nothing takes from the queue here.
        media.shared.alive.store(true, Ordering::SeqCst);
        for n in 0..5 {
            let key = (PathBuf::from(format!("/nowhere/{n}.wav")), Kind::Wave);
            media.ask(&ff, key.clone(), key.0.clone());
        }
        media.hold();
        assert!(media.shared.queue.lock().unwrap().jobs.is_empty());
        assert_eq!(media.kept(), 0, "asked for again after Show mode");
    }

    /// Wait (on a condition, not a time) for `key` to be made.
    fn until_made(media: &mut CueMedia, key: &Key) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !media.entries.get(key).is_some_and(|e| e.made.is_some()) {
            assert!(Instant::now() < deadline, "{key:?} not made");
            media.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_worker_that_dies_is_started_again_with_the_work_that_waits() {
        let ff = never_run();
        let mut media = CueMedia::default();
        let a = (PathBuf::from("/nowhere/a.wav"), Kind::Wave);
        media.ask(&ff, a.clone(), a.0.clone());
        // It runs: the file isn't there, so it is tried again later.
        until_made(&mut media, &a);
        assert!(matches!(
            media.entries[&a].made,
            Some(Made::Failed(Some(_)))
        ));
        // It dies...
        media.shared.queue.lock().unwrap().die = true;
        media.shared.wake.notify_all();
        let deadline = Instant::now() + Duration::from_secs(20);
        while media.shared.alive.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "it didn't stop");
            std::thread::sleep(Duration::from_millis(5));
        }
        // ...with work waiting (put there as `ask` would, without starting one).
        let b = (PathBuf::from("/nowhere/b.wav"), Kind::Wave);
        media.entries.insert(
            b.clone(),
            Entry {
                made: None,
                used: 0,
            },
        );
        media.shared.queue.lock().unwrap().jobs.push_back(Job {
            key: b.clone(),
            file: b.0.clone(),
        });
        // The next poll starts another, which does it.
        media.poll();
        assert!(media.shared.alive.load(Ordering::SeqCst));
        until_made(&mut media, &b);
    }

    #[test]
    fn what_was_forgotten_meanwhile_is_not_kept_and_a_failure_waits_for_forget() {
        let mut media = CueMedia::default();
        let a = (PathBuf::from("/m/a.wav"), Kind::Wave);
        // Made for a file forgotten since it was asked for: dropped.
        media
            .shared
            .done
            .lock()
            .unwrap()
            .push((a.clone(), Made::Wave(vec![0.5; WAVE_PEAKS].into())));
        media.poll();
        assert_eq!(media.kept(), 0);
        // A file FFmpeg couldn't read (or too slow) isn't run again...
        media.entries.insert(
            a.clone(),
            Entry {
                made: Some(Made::Failed(None)),
                used: 0,
            },
        );
        let ctx = egui::Context::default();
        let mut c = cue(crate::show::CueType::Audio, "x.wav");
        if let CueKind::Audio(m) = &mut c.kind {
            m.file = a.0.clone();
        }
        let ff = never_run();
        media.enabled = true;
        assert!(matches!(
            media.look(&ctx, Some(&ff), &c, true, Budget::Draw),
            Look::Nothing
        ));
        assert!(media.shared.queue.lock().unwrap().jobs.is_empty());
        // ...until it is forgotten.
        media.forget(&a.0);
        media.shared.alive.store(true, Ordering::SeqCst); // nothing takes it here
        assert!(matches!(
            media.look(&ctx, Some(&ff), &c, true, Budget::Draw),
            Look::Waiting
        ));
    }

    #[test]
    fn the_governor_holds_new_rows_back_without_starting_them() {
        let ctx = egui::Context::default();
        let ff = never_run();
        let mut media = CueMedia::default();
        media.enabled = true;
        media.shared.alive.store(true, Ordering::SeqCst); // nothing takes from the queue
        let mut c = cue(crate::show::CueType::Audio, "x.wav");
        if let CueKind::Audio(m) = &mut c.kind {
            m.file = PathBuf::from("/nowhere/x.wav");
        }
        for budget in [Budget::Paused, Budget::Later(Duration::from_millis(200))] {
            assert!(matches!(
                media.look(&ctx, Some(&ff), &c, true, budget),
                Look::Held
            ));
            assert!(media.shared.queue.lock().unwrap().jobs.is_empty());
        }
        assert!(matches!(
            media.look(&ctx, Some(&ff), &c, true, Budget::Draw),
            Look::Waiting
        ));
    }

    #[test]
    fn the_cache_keeps_a_bounded_number_and_lets_the_least_recently_drawn_go() {
        let mut media = CueMedia::default();
        for n in 0..KEEP + 50 {
            media.clock += 1;
            media.entries.insert(
                (PathBuf::from(format!("/m/{n}.wav")), Kind::Wave),
                Entry {
                    made: Some(Made::Wave(vec![0.5; WAVE_PEAKS].into())),
                    used: media.clock,
                },
            );
        }
        media.trim();
        assert_eq!(media.kept(), KEEP);
        // The oldest went; the newest stayed.
        assert!(
            !media
                .entries
                .contains_key(&(PathBuf::from("/m/0.wav"), Kind::Wave))
        );
        let last = PathBuf::from(format!("/m/{}.wav", KEEP + 49));
        assert!(media.entries.contains_key(&(last, Kind::Wave)));
    }

    #[test]
    fn a_queue_of_rows_scrolled_past_keeps_only_the_latest() {
        let ff = never_run();
        let mut media = CueMedia::default();
        // No worker takes from the queue here: asked for faster than it can
        // be worked, the queue never grows past its limit.
        media.shared.alive.store(true, Ordering::SeqCst);
        for n in 0..QUEUE * 3 {
            let key = (PathBuf::from(format!("/nowhere/{n}.wav")), Kind::Wave);
            media.ask(&ff, key.clone(), key.0.clone());
        }
        let q = media.shared.queue.lock().unwrap();
        assert_eq!(q.jobs.len(), QUEUE);
        // The latest first; the earliest were let go...
        assert_eq!(
            q.jobs.front().unwrap().key.0,
            PathBuf::from(format!("/nowhere/{}.wav", QUEUE * 3 - 1))
        );
        drop(q);
        // ...and are no longer waiting, so their rows ask again when drawn.
        assert_eq!(media.kept(), QUEUE);
    }
}
