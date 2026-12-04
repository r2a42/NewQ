//! Image sequences: numbered stills (`shot_0001.png … shot_2400.png`, a
//! render's output) played as a video through FFmpeg's `image2` demuxer.
//!
//! A video cue whose `MediaCue::sequence` is set names the frames by a
//! pattern in its `file` (`…/shot_%04d.png`, FFmpeg's own form: the number
//! is `%d` or `%0Nd`, a `%` in the name is `%%`); the sequence says the first
//! number, how many frames there are and the frame rate. An older NewQ reads
//! such a cue as a video of a file that isn't there: the missing-media path.
//!
//! What is here is pure, or reads one folder (`detect`, `Listing`): finding
//! a sequence from one of its files or from its folder, the frames' paths,
//! FFmpeg's input options, and words for gaps. A sequence is one unbroken
//! run of numbers (`image2` ends at the first number that isn't there), so
//! numbers past a gap are not part of it, and the words say so.

use crate::media::ffmpeg::{MediaInfo, VideoInfo};
use crate::show::ImageSequence;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The still formats a sequence can be made of (FFmpeg decodes each in every
/// build NewQ ships: the Mac's is built with all its decoders and zlib).
pub const EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "tif", "tiff", "dpx", "exr", "tga", "bmp",
];

/// The most frames a sequence is taken to have (more than an hour at 25
/// frames a second): a larger count in a file is cut to this before anything
/// lists the frames. Every frame is a line of the show network's list of
/// media and of its fetching order, which must stay well inside a message
/// (`net::proto::MAX_FRAME`, 64 MB: 100,000 paths are about 10 MB).
pub const MAX_FRAMES: u32 = 100_000;

/// The frame rate a new sequence plays at.
pub const DEFAULT_FPS: f64 = 25.0;

/// The frame rates a sequence can be given.
pub const MIN_FPS: f64 = 1.0;
pub const MAX_FPS: f64 = 240.0;

/// Whether a file is of a kind a sequence can be made of.
pub fn is_still(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
}

/// A sequence's file names: `prefix`, the number (at least `width` digits,
/// with leading zeros; 0 = as it comes), `suffix`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Pattern {
    pub prefix: String,
    pub width: usize,
    pub suffix: String,
}

impl Pattern {
    /// Read FFmpeg's form of a file name (`shot_%04d.png`, `%d`, `%%` for a
    /// `%`). None for a name with no number in it, or with two.
    pub fn parse(name: &str) -> Option<Pattern> {
        let mut prefix = String::new();
        let mut suffix = String::new();
        let mut width = None;
        let mut chars = name.chars().peekable();
        while let Some(c) = chars.next() {
            let out = if width.is_some() {
                &mut suffix
            } else {
                &mut prefix
            };
            if c != '%' {
                out.push(c);
                continue;
            }
            if chars.peek() == Some(&'%') {
                chars.next();
                out.push('%');
                continue;
            }
            // %d or %0Nd (or %Nd, which FFmpeg pads with zeros too).
            let mut digits = String::new();
            while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                digits.push(d);
                chars.next();
            }
            if chars.next() != Some('d') || width.is_some() {
                return None;
            }
            width = Some(digits.parse::<usize>().unwrap_or(0).min(10));
        }
        Some(Pattern {
            prefix,
            width: width?,
            suffix,
        })
    }

    /// FFmpeg's form of it (`%` in the name doubled).
    pub fn name(&self) -> String {
        let esc = |s: &str| s.replace('%', "%%");
        let num = if self.width > 0 {
            format!("%0{}d", self.width)
        } else {
            "%d".to_string()
        };
        format!("{}{num}{}", esc(&self.prefix), esc(&self.suffix))
    }

    /// The file name of frame `n`.
    pub fn frame_name(&self, n: u32) -> String {
        format!(
            "{}{:0width$}{}",
            self.prefix,
            n,
            self.suffix,
            width = self.width
        )
    }

    /// The number a file name of this sequence has (None: not one of its).
    pub fn number_of(&self, name: &str) -> Option<u32> {
        let digits = name
            .strip_prefix(&self.prefix)?
            .strip_suffix(&self.suffix)?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let padded = digits.len() > 1 && digits.starts_with('0');
        let fits = if self.width == 0 {
            !padded
        } else {
            digits.len() == self.width || (digits.len() > self.width && !padded)
        };
        fits.then(|| digits.parse().ok()).flatten()
    }

    /// A readable form for people: `shot_####.png` (`#` a digit), or
    /// `shot_#.png` with no padding.
    pub fn shown(&self) -> String {
        let num = "#".repeat(self.width.max(1));
        format!("{}{num}{}", self.prefix, self.suffix)
    }
}

/// The pattern a cue's file names (its file name in FFmpeg's form).
pub fn pattern_of(file: &Path) -> Option<Pattern> {
    Pattern::parse(&file.file_name()?.to_string_lossy())
}

/// Whether a path's file name is a sequence pattern (`%d`, `%04d`): what an
/// older NewQ leaves when it drops a cue's `sequence` on saving.
pub fn looks_like_pattern(file: &Path) -> bool {
    pattern_of(file).is_some()
}

/// The path of frame `n` of the sequence `file` names.
pub fn frame_path(file: &Path, n: u32) -> Option<PathBuf> {
    let p = pattern_of(file)?;
    Some(file.with_file_name(p.frame_name(n)))
}

/// Every frame's path, in order (`seq` is made safe first: see
/// `ImageSequence::safe`). Empty if `file` is not a pattern.
pub fn frame_paths(file: &Path, seq: &ImageSequence) -> Vec<PathBuf> {
    let Some(p) = pattern_of(file) else {
        return Vec::new();
    };
    let s = seq.safe();
    (0..s.count)
        .map(|i| file.with_file_name(p.frame_name(s.start + i)))
        .collect()
}

/// What FFmpeg is given for the sequence: the options before `-i` and the
/// path it reads (the folder's own `%` doubled, since the pattern is the
/// whole path to FFmpeg).
pub fn input_args(seq: &ImageSequence) -> Vec<String> {
    let s = seq.safe();
    [
        "-f",
        "image2",
        "-pattern_type",
        "sequence",
        "-framerate",
        &format!("{:.6}", s.fps),
        "-start_number",
        &s.start.to_string(),
        // Only the first number itself: by default FFmpeg looks a few
        // numbers on when it is missing, and would play a different frame.
        "-start_number_range",
        "1",
    ]
    .map(String::from)
    .to_vec()
}

/// The path FFmpeg is to read for a sequence at `file` (here, or a
/// follower's copy): the folder with `%` written `%%`.
///
/// A folder with a `%` whose name isn't readable text can't be written so
/// without changing it: `Err` says so in words.
pub fn ffmpeg_path(file: &Path) -> Result<PathBuf, String> {
    let Some(name) = file.file_name() else {
        return Ok(file.to_path_buf());
    };
    match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => {
            let raw = dir.as_os_str();
            let lossy = raw.to_string_lossy();
            if !lossy.contains('%') {
                return Ok(dir.join(name));
            }
            match raw.to_str() {
                Some(d) => Ok(PathBuf::from(d.replace('%', "%%")).join(name)),
                None => Err(format!(
                    "the image sequence's folder ({}) has a % in a name that isn't plain \
                     text, which FFmpeg can't be given: rename the folder",
                    dir.display()
                )),
            }
        }
        _ => Ok(PathBuf::from(name)),
    }
}

/// What a sequence is, from what FFprobe read of its first frame: a video
/// of `count` frames at its rate (the first frame's size and transparency),
/// never a still. FFprobe never reads the other frames.
pub fn info(first: &MediaInfo, seq: &ImageSequence) -> MediaInfo {
    let s = seq.safe();
    MediaInfo {
        duration: Some(s.duration()),
        video: first.video.as_ref().map(|v| VideoInfo {
            fps: s.fps,
            interlaced: false,
            sequence: Some(s),
            ..v.clone()
        }),
        has_audio: false,
        audio_channels: 0,
        is_still: false,
    }
}

/// A sequence found among a folder's files.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The pattern's path (the folder and FFmpeg's form of the name).
    pub file: PathBuf,
    pub pattern: Pattern,
    /// The unbroken run that is the sequence.
    pub start: u32,
    pub count: u32,
    /// Every number of the pattern in the folder (the run and any others).
    pub numbers: BTreeSet<u32>,
}

impl Found {
    pub fn last(&self) -> u32 {
        self.start + self.count.saturating_sub(1)
    }

    /// The sequence for a cue, at `fps`.
    pub fn sequence(&self, fps: f64) -> ImageSequence {
        ImageSequence {
            start: self.start,
            count: self.count,
            fps,
        }
    }

    /// The numbers missing between the first and the last of the pattern in
    /// the folder, as runs (first, last).
    pub fn gaps(&self) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut prev: Option<u32> = None;
        for &n in &self.numbers {
            if let Some(p) = prev
                && n > p + 1
            {
                out.push((p + 1, n - 1));
            }
            prev = Some(n);
        }
        out
    }

    /// Frames of the pattern in the folder that are not in the run.
    pub fn left_out(&self) -> usize {
        self.numbers.len().saturating_sub(self.count as usize)
    }

    /// The gaps in words, for a person (None: there are none).
    pub fn gap_words(&self) -> Option<String> {
        let gaps = self.gaps();
        if gaps.is_empty() {
            return None;
        }
        let n = |v: u32| format!("{v:0w$}", w = self.pattern.width);
        let mut listed: Vec<String> = gaps
            .iter()
            .take(4)
            .map(|&(a, b)| {
                if a == b {
                    n(a)
                } else {
                    format!("{} to {}", n(a), n(b))
                }
            })
            .collect();
        if gaps.len() > 4 {
            listed.push(format!("{} more gaps", gaps.len() - 4));
        }
        let missing: u64 = gaps.iter().map(|&(a, b)| u64::from(b - a) + 1).sum();
        let frames = if missing == 1 {
            "frame is"
        } else {
            "frames are"
        };
        let left = self.left_out();
        let others = if left == 1 {
            "1 frame past a gap is left out".to_string()
        } else {
            format!("{left} frames past a gap are left out")
        };
        Some(format!(
            "{missing} {frames} missing ({}). It plays the unbroken run {} to {} ({} frames); {others}.",
            listed.join(", "),
            n(self.start),
            n(self.last()),
            self.count,
        ))
    }
}

/// The last run of digits in a file name, split around: (prefix, digits, suffix).
fn split_number(name: &str) -> Option<(&str, &str, &str)> {
    let bytes = name.as_bytes();
    let end = bytes.iter().rposition(u8::is_ascii_digit)? + 1;
    let start = bytes[..end]
        .iter()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |i| i + 1);
    // Too long to be a frame number (a date and time, a hash).
    if end - start > 9 {
        return None;
    }
    Some((&name[..start], &name[start..end], &name[end..]))
}

/// The pattern a file of a sequence belongs to, given the names beside it:
/// a number with leading zeros is padded to its length; one without is
/// padded as its fellows with leading zeros are (`shot_1000.png` among
/// `shot_0999.png`), else not at all.
fn pattern_for(name: &str, names: &[String]) -> Option<Pattern> {
    let (prefix, digits, suffix) = split_number(name)?;
    let padded = digits.len() > 1 && digits.starts_with('0');
    let width = if padded {
        digits.len()
    } else {
        names
            .iter()
            .filter_map(|n| split_number(n))
            .filter(|(p, d, s)| *p == prefix && *s == suffix && d.len() > 1 && d.starts_with('0'))
            .map(|(_, d, _)| d.len())
            .filter(|w| *w <= digits.len())
            .max()
            .unwrap_or(0)
    };
    Some(Pattern {
        prefix: prefix.to_string(),
        width,
        suffix: suffix.to_string(),
    })
}

/// The pattern a numbered file's own name gives, with no fellows to say
/// otherwise (`frame_0007.png` -> `frame_%04d.png`).
pub fn pattern_of_name(name: &str) -> Option<Pattern> {
    pattern_for(name, &[])
}

#[cfg(test)]
thread_local! {
    /// Folders listed on this thread (tests: none on the main loop's paths).
    pub static LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count a folder listed on this thread (tests).
fn listed_here() {
    #[cfg(test)]
    LISTED.with(|l| l.set(l.get() + 1));
}

/// The still files' names in a folder (not hidden, not folders), sorted.
pub fn still_names(dir: &Path) -> Vec<String> {
    listed_here();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file() || t.is_symlink()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.') && is_still(Path::new(n)))
        .collect();
    v.sort();
    v
}

/// The unbroken run of `numbers` that holds `n`.
fn run_around(numbers: &BTreeSet<u32>, n: u32) -> (u32, u32) {
    let mut a = n;
    while a > 0 && numbers.contains(&(a - 1)) {
        a -= 1;
    }
    let mut b = n;
    while b < u32::MAX && numbers.contains(&(b + 1)) {
        b += 1;
    }
    (a, b - a + 1)
}

/// The longest unbroken run of `numbers` (the first of the longest).
fn longest_run(numbers: &BTreeSet<u32>) -> Option<(u32, u32)> {
    let mut best: Option<(u32, u32)> = None;
    let mut cur: Option<(u32, u32)> = None;
    for &n in numbers {
        cur = match cur {
            Some((s, c)) if s + c == n => Some((s, c + 1)),
            _ => Some((n, 1)),
        };
        if let Some(c) = cur
            && best.is_none_or(|b| c.1 > b.1)
        {
            best = cur;
        }
    }
    best
}

fn numbers_of(p: &Pattern, names: &[String]) -> BTreeSet<u32> {
    names.iter().filter_map(|n| p.number_of(n)).collect()
}

/// The sequence `file` is a frame of, from the names in its folder (`names`:
/// `still_names`): the unbroken run that holds it. None if it isn't a still,
/// has no number, or no frame beside it continues it.
pub fn detect_among(file: &Path, names: &[String]) -> Option<Found> {
    if !is_still(file) {
        return None;
    }
    let name = file.file_name()?.to_string_lossy().into_owned();
    let pattern = pattern_for(&name, names)?;
    let me = pattern.number_of(&name)?;
    let numbers = numbers_of(&pattern, names);
    let (start, count) = run_around(&numbers, me);
    (count >= 2).then(|| Found {
        file: file.with_file_name(pattern.name()),
        pattern,
        start,
        count,
        numbers,
    })
}

/// `detect_among`, reading the folder (one listing).
pub fn detect(file: &Path) -> Option<Found> {
    let dir = file.parent()?;
    detect_among(file, &still_names(dir))
}

/// The sequence a folder holds, from its names: of the patterns its stills
/// make, the one with the most frames, and of it the longest unbroken run.
pub fn detect_in_folder_among(dir: &Path, names: &[String]) -> Option<Found> {
    let mut groups: HashMap<Pattern, BTreeSet<u32>> = HashMap::new();
    for n in names {
        if let Some(p) = pattern_for(n, names)
            && let Some(v) = p.number_of(n)
        {
            groups.entry(p).or_default().insert(v);
        }
    }
    let (pattern, numbers) = groups
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        // The most frames; then the first by name, so the answer is the same each time.
        .max_by(|a, b| {
            a.1.len()
                .cmp(&b.1.len())
                .then_with(|| b.0.name().cmp(&a.0.name()))
        })?;
    let (start, count) = longest_run(&numbers)?;
    (count >= 2).then(|| Found {
        file: dir.join(pattern.name()),
        pattern,
        start,
        count,
        numbers,
    })
}

/// `detect_in_folder_among`, reading the folder.
pub fn detect_in_folder(dir: &Path) -> Option<Found> {
    detect_in_folder_among(dir, &still_names(dir))
}

/// The sequence a cue names, as it stands in its folder now: the same
/// pattern, with its frames listed again (for the cue's page and for
/// relinking). None if the folder can't be read or has none of its frames.
pub fn rescan(file: &Path) -> Option<Found> {
    let pattern = pattern_of(file)?;
    let names = still_names(file.parent()?);
    let numbers = numbers_of(&pattern, &names);
    let first = *numbers.first()?;
    let (start, count) = run_around(&numbers, first);
    let (start, count) = longest_run(&numbers)
        .filter(|l| l.1 > count)
        .unwrap_or((start, count));
    Some(Found {
        file: file.to_path_buf(),
        pattern,
        start,
        count,
        numbers,
    })
}

/// Which of a sequence's frames are missing, from one listing of its
/// folder (`names`). At most `limit` are listed.
#[cfg_attr(not(test), allow(dead_code))]
pub fn missing_among(file: &Path, seq: &ImageSequence, names: &[String], limit: usize) -> Vec<u32> {
    let Some(p) = pattern_of(file) else {
        return Vec::new();
    };
    let have: BTreeSet<u32> = numbers_of(&p, names);
    let s = seq.safe();
    (s.start..s.start + s.count)
        .filter(|n| !have.contains(n))
        .take(limit)
        .collect()
}

/// Whether every frame of a sequence is there, looked at cheaply: its folder
/// is listed once, and again only when the folder's modified time changes
/// (a frame added, removed or renamed changes it). For the check of missing
/// media that runs every second on a thread: a sequence of thousands of
/// frames is not looked at frame by frame each time.
#[derive(Default)]
pub struct Listing {
    folders: HashMap<PathBuf, Listed>,
}

/// One folder as last listed: its time then, its stills' names and sizes.
struct Listed {
    stood: Option<std::time::SystemTime>,
    /// When it was listed (a folder's time can be too coarse to show a
    /// frame written just after it was listed: `RELIST_INCOMPLETE`).
    at: std::time::Instant,
    #[cfg_attr(not(test), allow(dead_code))]
    names: std::sync::Arc<Vec<String>>,
    sizes: std::sync::Arc<HashMap<String, u64>>,
}

/// A folder whose sequence lacks frames is listed again this long after the
/// last listing, whatever its time says (times of a second or two, as on FAT
/// and some network shares, hide frames written in the same second).
pub const RELIST_INCOMPLETE: std::time::Duration = std::time::Duration::from_secs(3);

/// What a sequence's frames come to on the disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OnDisk {
    /// Frames there (of `count`).
    pub frames: u32,
    pub bytes: u64,
}

impl Listing {
    fn listed(&mut self, dir: &Path) -> &Listed {
        let stood = std::fs::metadata(dir).ok().and_then(|m| m.modified().ok());
        let fresh = self
            .folders
            .get(dir)
            .is_some_and(|l| l.stood == stood && stood.is_some());
        if !fresh {
            listed_here();
            let mut sizes = HashMap::new();
            let mut names = Vec::new();
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || !is_still(Path::new(&name)) {
                        continue;
                    }
                    // (Follows a link, as FFmpeg will.)
                    if let Ok(m) = std::fs::metadata(e.path())
                        && m.is_file()
                    {
                        sizes.insert(name.clone(), m.len());
                        names.push(name);
                    }
                }
            }
            names.sort();
            self.folders.insert(
                dir.to_path_buf(),
                Listed {
                    stood,
                    at: std::time::Instant::now(),
                    names: std::sync::Arc::new(names),
                    sizes: std::sync::Arc::new(sizes),
                },
            );
        }
        &self.folders[dir]
    }

    /// The still names in `dir`, from the last listing while the folder's
    /// time is the same.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn names(&mut self, dir: &Path) -> std::sync::Arc<Vec<String>> {
        self.listed(dir).names.clone()
    }

    /// Whether all of a sequence's frames are there.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn all_there(&mut self, file: &Path, seq: &ImageSequence) -> bool {
        let Some(dir) = file.parent() else {
            return false;
        };
        let names = self.names(dir);
        if missing_among(file, seq, &names, 1).is_empty() {
            return true;
        }
        if self.stale(dir) {
            let names = self.names(dir);
            return missing_among(file, seq, &names, 1).is_empty();
        }
        false
    }

    /// Forget a folder's listing if it is older than `RELIST_INCOMPLETE`
    /// (its sequence lacks frames): whether it was.
    fn stale(&mut self, dir: &Path) -> bool {
        let old = self
            .folders
            .get(dir)
            .is_some_and(|l| l.at.elapsed() >= RELIST_INCOMPLETE);
        if old {
            self.folders.remove(dir);
        }
        old
    }

    /// How many of a sequence's frames are there, and their size in all.
    pub fn on_disk(&mut self, file: &Path, seq: &ImageSequence) -> OnDisk {
        let (Some(dir), Some(p)) = (file.parent(), pattern_of(file)) else {
            return OnDisk::default();
        };
        let s = seq.safe();
        let count = |me: &mut Listing| {
            let sizes = me.listed(dir).sizes.clone();
            let mut out = OnDisk::default();
            for (name, size) in sizes.iter() {
                if let Some(n) = p.number_of(name)
                    && n >= s.start
                    && n - s.start < s.count
                {
                    out.frames += 1;
                    out.bytes += size;
                }
            }
            out
        };
        let out = count(self);
        if out.frames < s.count && self.stale(dir) {
            return count(self);
        }
        out
    }

    /// Make the listings look older than they are (tests: as if
    /// `RELIST_INCOMPLETE` had passed).
    #[cfg(test)]
    pub fn age(&mut self) {
        for l in self.folders.values_mut() {
            if let Some(t) = l.at.checked_sub(RELIST_INCOMPLETE) {
                l.at = t;
            }
        }
    }

    /// Forget the folders not in `keep` (sequences no cue names now).
    pub fn retain(&mut self, keep: &std::collections::HashSet<PathBuf>) {
        self.folders.retain(|d, _| keep.contains(d));
    }
}

/// What the cue's page says of a sequence: its pattern, frames and rate.
pub fn summary(file: &Path, seq: &ImageSequence) -> String {
    let s = seq.safe();
    let shown = pattern_of(file).map_or_else(|| file.display().to_string(), |p| p.shown());
    let w = pattern_of(file).map_or(0, |p| p.width);
    let secs = f64::from(s.count) / s.fps;
    format!(
        "{shown}: {} frames ({:0w$} to {:0w$}) at {} a second, {}",
        s.count,
        s.start,
        s.start + s.count.saturating_sub(1),
        fps_words(s.fps),
        crate::ui::fmt_time(secs),
    )
}

/// A frame rate for people: `25`, `29.97`.
pub fn fps_words(fps: f64) -> String {
    let r = (fps * 1000.0).round() / 1000.0;
    if (r - r.round()).abs() < 1e-9 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r}")
    }
}

#[cfg(test)]
mod tests;
