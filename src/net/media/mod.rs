//! The media manager: the store (`net::store`) run in the app (stage 2b's
//! media half; rulings R4, R13 to R20 of `.claude/notes/network-plan.md`).
//!
//! - On the primary (`manager::Manager`, primary side): the show's media and
//!   the library folders are listed and hashed on a thread whenever they
//!   change (a hash cache beside the log keeps a restart from reading them
//!   again), with what FFprobe reads from each used file (its length, so a
//!   computer that hasn't the file yet keeps the cue's timing); the version is
//!   published and served, and the files are watched for edits. The order the
//!   others fetch in is worked out here for everyone (`order`), from the
//!   playheads and the running timelines.
//! - On every other computer of the network: a store beside the log, a
//!   `Puller` following the primary (and the computers that have the files),
//!   and a server of its own store for the others.
//! - `local_path`: where this computer has the file a show path names. Alone
//!   or on the primary it is the path itself; on another computer of the
//!   network it is the store's verified object, or why it isn't here yet.
//!   **A partial file is never handed out** (R20): only `Store::resolve`'s
//!   answer is.
//!
//! Nothing here waits on a disk hash, a transfer or the network on the main
//! thread; every answer is from memory.

pub mod card;
pub mod manager;
pub mod order;
pub mod words;

#[cfg(test)]
mod tests;

pub use manager::{Manager, MediaReport, MediaView};
pub use order::{Positions, order};

use super::store::{Availability, Puller, Store, paths};
use parking_lot::RwLock;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where this computer has the file a show names.
#[derive(Clone, Debug, PartialEq)]
pub enum Local {
    /// Here, whole and verified: play this.
    Here(PathBuf),
    /// On its way (or waiting its turn): a card says so in the cue's place.
    Transferring(Transfer),
    /// No computer has it (missing on the primary too).
    NotFound,
}

impl Local {
    pub fn here(&self) -> Option<&Path> {
        match self {
            Local::Here(p) => Some(p),
            _ => None,
        }
    }

    pub fn is_here(&self) -> bool {
        matches!(self, Local::Here(_))
    }
}

/// A file on its way: how far along it is (None: not known yet, the list of
/// media hasn't come from the primary).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transfer {
    pub done: u64,
    pub total: u64,
    /// Seconds to go at its own rate, once known.
    pub eta_secs: Option<f64>,
    /// The list of media is known (else everything is "waiting").
    pub known: bool,
}

impl Transfer {
    pub const WAITING: Transfer = Transfer {
        done: 0,
        total: 0,
        eta_secs: None,
        known: false,
    };

    /// Percent, by bytes (never 100 until it is here).
    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        (self.done as f64 * 100.0 / self.total as f64).min(99.0)
    }
}

/// Answers `local_path` on a computer that takes its media from a primary.
pub trait Finder: Send + Sync {
    fn local(&self, show_path: &Path) -> Local;
    /// What the primary read from the file (its length), if it has said.
    fn facts(&self, show_path: &Path) -> Option<super::store::manifest::Facts>;
    /// Changes whenever an answer of `local` may have changed (a file came,
    /// a new version was taken up).
    fn generation(&self) -> u64;
    /// Where an image sequence's frames are put together under their own
    /// names once all are here (`local_sequence`): beside the store. None:
    /// the system's temporary folder.
    fn sequence_dir(&self) -> Option<PathBuf> {
        None
    }
}

// ---- Image sequences (`media::sequence`) ----

/// Where this computer has an image sequence's frames, asked of `f` frame by
/// frame (from memory): not until every frame is here, whole and verified
/// (R20: never a partial set, as never a partial file). Then the frames, each
/// the store's verified object, are linked under their own names in a
/// folder of their own (`linked`), which FFmpeg's `image2` reads; until that
/// folder is made, on a thread, the sequence is still on its way.
///
/// A frame no computer has makes the whole "not found". The bytes on the
/// way are worked out from the frames still coming (the ones here are taken
/// to be of their average size).
#[cfg_attr(not(test), allow(dead_code))]
pub fn local_sequence(f: &dyn Finder, file: &Path, seq: &crate::show::ImageSequence) -> Local {
    settle(f, file, seq, &frames_here(f, file, seq))
}

/// `local_sequence` from what `frames_here` said (which the engine keeps
/// while the finder's generation stands).
pub fn settle(
    f: &dyn Finder,
    file: &Path,
    seq: &crate::show::ImageSequence,
    frames: &Result<Vec<PathBuf>, Local>,
) -> Local {
    match frames {
        // Every frame where the show says (a primary that took control, for
        // frames added since): read where they are.
        Ok(objects)
            if crate::media::sequence::frame_paths(file, seq)
                .iter()
                .eq(objects.iter()) =>
        {
            Local::Here(file.to_path_buf())
        }
        Ok(objects) => linked(f.sequence_dir(), file, seq, objects),
        Err(other) => other.clone(),
    }
}

/// Every frame's verified object, in order, or what stands in the way.
pub fn frames_here(
    f: &dyn Finder,
    file: &Path,
    seq: &crate::show::ImageSequence,
) -> Result<Vec<PathBuf>, Local> {
    let frames = crate::media::sequence::frame_paths(file, seq);
    if frames.is_empty() {
        return Err(Local::NotFound);
    }
    let mut here = Vec::with_capacity(frames.len());
    let (mut done, mut total, mut coming) = (0u64, 0u64, 0u64);
    let mut known = true;
    let mut eta: Option<f64> = None;
    for fr in &frames {
        match f.local(fr) {
            Local::Here(p) => here.push(p),
            Local::NotFound => return Err(Local::NotFound),
            Local::Transferring(t) => {
                known &= t.known;
                done += t.done;
                total += t.total;
                coming += 1;
                eta = match (eta, t.eta_secs) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
        }
    }
    if here.len() == frames.len() {
        return Ok(here);
    }
    // The frames here, at the average size of those still coming.
    let each = total.checked_div(coming).unwrap_or(0);
    let had = each * here.len() as u64;
    Err(Local::Transferring(Transfer {
        done: done + had,
        total: total + had,
        eta_secs: eta,
        known,
    }))
}

/// How the folder for a sequence's frames stands.
#[derive(Clone, Debug, PartialEq)]
enum Linking {
    Making,
    Made,
}

static LINKED: parking_lot::Mutex<Option<std::collections::HashMap<PathBuf, Linking>>> =
    parking_lot::Mutex::new(None);

/// The folder of a sequence whose frames are `objects` (the store's): named
/// by them, so a new version of a frame is a new folder. Here once it is
/// made (from memory); made on a thread the first time it is asked for, the
/// frames hard-linked (copied where a link can't be made) into a folder
/// beside it, renamed into place when whole: no partial folder is ever read.
pub fn linked(
    base: Option<PathBuf>,
    file: &Path,
    seq: &crate::show::ImageSequence,
    objects: &[PathBuf],
) -> Local {
    use sha2::{Digest, Sha256};
    let Some(pattern) = crate::media::sequence::pattern_of(file) else {
        return Local::NotFound;
    };
    let base = base.unwrap_or_else(|| std::env::temp_dir().join("newq-sequences"));
    let mut h = Sha256::new();
    h.update(pattern.name().as_bytes());
    h.update(seq.safe().start.to_le_bytes());
    for o in objects {
        h.update(b"\n");
        h.update(o.to_string_lossy().as_bytes());
    }
    let key = crate::net::store::manifest::hex(&h.finalize()[..16]);
    let dir = base.join(&key);
    let here = Local::Here(dir.join(pattern.name()));
    let making = Local::Transferring(Transfer {
        done: 1,
        total: 1,
        eta_secs: None,
        known: true,
    });
    let mut map = LINKED.lock();
    let map = map.get_or_insert_with(Default::default);
    match map.get(&dir) {
        Some(Linking::Made) => return here,
        Some(Linking::Making) => return making,
        None => {}
    }
    map.insert(dir.clone(), Linking::Making);
    let (objects, start) = (objects.to_vec(), seq.safe().start);
    let d = dir.clone();
    let spawned = std::thread::Builder::new()
        .name("sequence-links".into())
        .spawn(move || {
            let d2 = d.clone();
            let _said = crate::crash::OnPanic(move || {
                if let Some(m) = LINKED.lock().as_mut() {
                    m.remove(&d2);
                }
            });
            let made = make_links(&d, &pattern, start, &objects);
            let mut m = LINKED.lock();
            let m = m.get_or_insert_with(Default::default);
            match made {
                Ok(()) => {
                    m.insert(d, Linking::Made);
                }
                Err(e) => {
                    // Asked again, it is tried again.
                    log::warn!(
                        "media: the frames of {} couldn't be put together: {e}",
                        d.display()
                    );
                    m.remove(&d);
                }
            }
        });
    if spawned.is_err() {
        map.remove(&dir);
    }
    making
}

/// Make `dir` with frame `start + i` named as the pattern names it, each a
/// hard link to (or a copy of) `objects[i]`; built under another name and
/// renamed, so `dir` is whole or not there.
fn make_links(
    dir: &Path,
    pattern: &crate::media::sequence::Pattern,
    start: u32,
    objects: &[PathBuf],
) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let parent = dir.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = parent.join(format!(
        ".{}.part-{}-{}",
        dir.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let filled = (|| {
        for (i, o) in objects.iter().enumerate() {
            let name = tmp.join(pattern.frame_name(start + i as u32));
            if std::fs::hard_link(o, &name).is_err() {
                std::fs::copy(o, &name)?;
            }
        }
        Ok::<(), std::io::Error>(())
    })();
    if let Err(e) = filled {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    match std::fs::rename(&tmp, dir) {
        Ok(()) => Ok(()),
        // Made meanwhile by another (the same frames): that one will do.
        Err(_) if dir.is_dir() => {
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(e)
        }
    }
}

/// Whether a finder is in place (read first, so that alone it costs one load).
static ACTIVE: AtomicBool = AtomicBool::new(false);
static FINDER: RwLock<Option<Arc<dyn Finder>>> = RwLock::new(None);

/// Where this computer has the file `path` names. Alone or on the primary:
/// the path itself, at the cost of one atomic load and a copy of the path.
pub fn local_path(path: &Path) -> Local {
    if !ACTIVE.load(Ordering::Acquire) {
        return Local::Here(path.to_path_buf());
    }
    match finder() {
        Some(f) => f.local(path),
        None => Local::Here(path.to_path_buf()),
    }
}

/// The finder in place, if this computer takes its media from a primary.
pub fn finder() -> Option<Arc<dyn Finder>> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    FINDER.read().clone()
}

/// Put a finder in place (a computer joining a show network as a follower),
/// or take it away (None: back to the paths themselves).
pub fn set_finder(f: Option<Arc<dyn Finder>>) {
    let on = f.is_some();
    *FINDER.write() = f;
    ACTIVE.store(on, Ordering::Release);
}

/// The finder of a follower: the puller's knowledge and the store's verified
/// objects. Until the puller is running (the primary's server not yet heard
/// of), everything is on its way.
#[derive(Default)]
pub struct StoreFinder {
    inner: RwLock<Option<Arc<Puller>>>,
    /// Bumped when the puller is replaced.
    swaps: std::sync::atomic::AtomicU64,
}

impl StoreFinder {
    pub fn set_puller(&self, p: Option<Arc<Puller>>) {
        *self.inner.write() = p;
        self.swaps.fetch_add(1, Ordering::SeqCst);
    }

    fn puller(&self) -> Option<Arc<Puller>> {
        self.inner.read().clone()
    }
}

/// What a store and its puller say about a show path.
pub fn local_in(puller: &Puller, show_path: &Path) -> Local {
    let text = paths::path_text(show_path);
    match puller.availability(&text) {
        // Only the store's verified object, never anything else.
        Availability::Here => match puller.store().resolve(&text) {
            Some(p) => Local::Here(p),
            None => Local::Transferring(Transfer::WAITING),
        },
        Availability::Transferring { done, total } => {
            let eta_secs = puller.file_progress(&text).and_then(|f| f.eta_secs);
            Local::Transferring(Transfer {
                done,
                total,
                eta_secs,
                known: true,
            })
        }
        Availability::NotFound => Local::NotFound,
        Availability::NotInShow => Local::Transferring(Transfer::WAITING),
    }
}

impl Finder for StoreFinder {
    fn local(&self, show_path: &Path) -> Local {
        match self.puller() {
            Some(p) => local_in(&p, show_path),
            None => Local::Transferring(Transfer::WAITING),
        }
    }

    fn facts(&self, show_path: &Path) -> Option<super::store::manifest::Facts> {
        let p = self.puller()?;
        let m = p.store().current()?;
        m.find(&paths::path_text(show_path))?.facts.clone()
    }

    fn sequence_dir(&self) -> Option<PathBuf> {
        Some(self.puller()?.store().root().join("sequences"))
    }

    fn generation(&self) -> u64 {
        let swaps = self.swaps.load(Ordering::SeqCst);
        let Some(p) = self.puller() else {
            return swaps;
        };
        let store = p.store();
        let id = store.current_id().unwrap_or_default();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        (swaps, store.generation(), id).hash(&mut h);
        h.finish()
    }
}

// ---- Take control (stage 5) ----

/// The finder of a primary that took control: the files it had as a
/// follower are in its store, not at the show's paths (those were the old
/// primary's). A file the store has is played from it (whole and verified
/// only, R20); one the old primary had that is neither in the store nor on
/// this disk is "not found" (its card shows here; the computers that have it
/// play it); anything else (a file added since, on this computer) is played
/// where it is, as on any primary.
pub struct PrimaryFinder(pub Store);

impl Finder for PrimaryFinder {
    fn local(&self, show_path: &Path) -> Local {
        let text = paths::path_text(show_path);
        if let Some(p) = self.0.resolve_latest(&text) {
            return Local::Here(p);
        }
        if self.0.find_latest(&text).is_some() && !show_path.is_file() {
            return Local::NotFound;
        }
        Local::Here(show_path.to_path_buf())
    }

    fn facts(&self, show_path: &Path) -> Option<super::store::manifest::Facts> {
        self.0.find_latest(&paths::path_text(show_path))?.facts
    }

    fn sequence_dir(&self) -> Option<PathBuf> {
        Some(self.0.root().join("sequences"))
    }

    fn generation(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        (
            self.0.generation(),
            self.0.current_id(),
            self.0.pending_id(),
        )
            .hash(&mut h);
        h.finish()
    }
}

/// A follower's store, served to the other computers (so they can fetch from
/// it as well as from the primary).
pub struct StoreServes(pub Store);

impl super::store::Provider for StoreServes {
    fn current_manifest(&self) -> Option<super::store::Manifest> {
        self.0.current()
    }

    fn manifest(&self, id: &str) -> Option<super::store::Manifest> {
        self.0.manifest(id)
    }

    fn object(&self, sha: &str) -> super::store::Served {
        let found = self
            .0
            .objects()
            .into_iter()
            .filter(|(k, _)| k.sha == sha)
            .min_by(|a, b| a.0.cmp(&b.0));
        match found {
            Some((k, size)) => super::store::Served::File {
                path: self.0.object_path(&k),
                size,
            },
            None => super::store::Served::NotHere,
        }
    }
}
