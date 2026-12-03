//! Displays' MPCDI files (`show::MpcdiRef`, `mpcdi.rs`) as the app keeps
//! them from pass to pass, in the manner of the model screens'
//! (`stage_live_models.rs`): each file read on an "mpcdi-read" thread, every
//! file through `locate` (on a show network's computer only whole, checked
//! copies: R20), kept by what was read (the file as it stood: where `locate`
//! found it, its length and when it was written), read again when it
//! changes on disk (two looks in a row agreeing, `watch_every`), when the
//! regions wanted of it change, or when it comes (a follower's copy still
//! arriving, a missing file put back). Each display's picture of its
//! region is baked (`mpcdi::bake`) at its window's size on an "mpcdi-bake"
//! thread, and uploaded here, once, as a `LensMap`.
//!
//! Until a display's map is ready (the file arriving, read, baked; or it
//! can't be used) the display shows its own corner pin, mesh and edge
//! blend: `map` is None and the app draws it as if it had no MPCDI file.
//! Once a file has been read whole, that read (and its pictures) is kept
//! while the file is missing, can't be used as it now is, or a new copy is
//! on its way (`Kept`, said on the row); it is read again when it changes.
//! Only removing the file or switching it off gives the display's own warp
//! back. A read or bake whose thread wouldn't start, or stopped before it
//! knew how the file stood, is tried again after `RETRY_FIRST` (doubling to
//! `RETRY_MOST`) and said once.

use crate::mapped::{CpuMap, LensMap};
use crate::mpcdi::{Content, Layout, RegionMaps};
use crate::show::{OutputId, Show};
use crate::stage3d::load::Found;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// How often the files read are looked at for a change on disk.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);

/// How a file stood when looked at.
#[derive(Clone, Debug, PartialEq)]
pub enum Stood {
    /// Where `locate` found it, its length and when it was last written.
    Here(PathBuf, u64, Option<std::time::SystemTime>),
    /// On its way from the primary.
    Arriving,
    Missing,
}

/// How `path` stands now (a `stat`; on a thread).
pub fn stood(path: &Path, locate: fn(&Path) -> Found) -> Stood {
    match locate(path) {
        Found::Here(p) => match std::fs::metadata(&p) {
            Ok(m) if m.is_file() => Stood::Here(p, m.len(), m.modified().ok()),
            _ => Stood::Missing,
        },
        Found::Arriving => Stood::Arriving,
        Found::Missing => Stood::Missing,
    }
}

/// What a read hands back: how the file stood (None: the thread stopped
/// before it knew), and what was read of it.
type Read = (Option<Stood>, Result<(Arc<Layout>, Regions), String>);
type Regions = BTreeMap<String, Result<Arc<RegionMaps>, String>>;

/// The first wait before a read or bake that couldn't be done for a reason
/// not of the file's (a thread that wouldn't start, or stopped before it
/// knew how the file stood) is tried again; it doubles up to `RETRY_MOST`.
pub const RETRY_FIRST: Duration = Duration::from_secs(2);
pub const RETRY_MOST: Duration = Duration::from_secs(60);

/// When to try again after `tries` such failures in a row, from `now`.
fn retry_after(now: Instant, tries: u32) -> Instant {
    let wait = RETRY_FIRST
        .checked_mul(1 << tries.saturating_sub(1).min(5))
        .unwrap_or(RETRY_MOST)
        .min(RETRY_MOST);
    now.checked_add(wait).unwrap_or(now)
}

/// Why a file as it stands now isn't what a display uses: the last whole
/// read of it is kept meanwhile (a blip never drops a display to its own
/// warp mid-show), and it is read again when it changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    /// The file can't be found now.
    Missing,
    /// The file as it is now can't be used, and why.
    Unreadable(String),
}

/// One file, and the regions the displays want of it.
#[derive(Default)]
struct FileEntry {
    ids: BTreeSet<String>,
    /// How it stood when last read (or tried).
    stood: Option<Stood>,
    /// The read in use: the last whole one, or (none ever was) the failure.
    read: Option<Result<(Arc<Layout>, Regions), String>>,
    /// Set while `read` is a whole read kept though the file now isn't.
    kept: Option<Kept>,
    /// Regions of `read` kept from an earlier read because the file as it
    /// is now has them wrong, and why.
    kept_regions: BTreeMap<String, String>,
    /// Counts reads, for the bakes' keys.
    serial: u64,
    loading: Option<(BTreeSet<String>, Receiver<Read>)>,
    /// What the last look found when not as read (a second look agreeing
    /// reads it again).
    changed: Option<Stood>,
    stale: bool,
    /// A read that couldn't be done for a reason not of the file's is tried
    /// again at this time (`retries` in a row so far).
    retry_at: Option<Instant>,
    retries: u32,
    /// What was last said of this file, so a failure is said once.
    said: Option<String>,
}

impl FileEntry {
    /// Say `line` unless it was the last thing said of this file.
    fn say(&mut self, line: String, out: &mut Vec<String>) {
        if self.said.as_ref() != Some(&line) {
            self.said = Some(line.clone());
            out.push(line);
        }
    }
}

/// What a bake was made from: the read, the region, the size, the
/// projector's gamma, how the display uses the places and its feed.
type BakeKey = (PathBuf, u64, String, (u32, u32), u32, Content, OutputId);

#[derive(Default)]
struct BakeEntry {
    /// The last bake: its key, the map, whether it has a black level.
    done: Option<(BakeKey, Arc<CpuMap>, bool)>,
    /// It uploaded (dropped with a lost device).
    gpu: Option<Arc<LensMap>>,
    baking: Option<(BakeKey, bool, Receiver<Option<CpuMap>>)>,
    failed: Option<BakeKey>,
    /// Its thread wouldn't start: tried again at this time (`retries` in a
    /// row so far).
    retry_at: Option<Instant>,
    retries: u32,
}

/// Starts a thread called `name` running `f`; false if it couldn't (a
/// test's stand-in says so on purpose).
pub type Spawn = fn(&'static str, Box<dyn FnOnce() + Send>) -> bool;

fn spawn(name: &'static str, f: Box<dyn FnOnce() + Send>) -> bool {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .is_ok()
}

/// A display's window here wants its region's map at this size.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub display: OutputId,
    pub size: (u32, u32),
    /// The projector's gamma (the display's edge blend's).
    pub gamma: f32,
    pub content: Content,
    /// The picture it shows through the warp: its own, or (`Content::Buffer`)
    /// the whole picture it shows part of.
    pub feed: OutputId,
}

/// How a display's MPCDI file stands, for its row.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// It names no file.
    NoFile,
    Reading,
    Arriving,
    Missing,
    /// It can't be used, and why (a sentence's end).
    Failed(String),
    /// Read: its region's facts; `kept` if the file now isn't as read
    /// (that read is used meanwhile).
    Read {
        profile: crate::mpcdi::Profile,
        resolution: (u32, u32),
        blend: bool,
        black: bool,
        kept: Option<Kept>,
    },
}

impl Status {
    /// In words, for the display's row (`name`: the file's name).
    pub fn words(&self, name: &str, region: &str) -> String {
        const OWN: &str = "the display's own corner pin, mesh and edge blend are used meanwhile";
        match self {
            Status::NoFile => format!(
                "No MPCDI file is chosen: {}.",
                OWN.replace(" meanwhile", "")
            ),
            Status::Read {
                kept: Some(kept), ..
            } => match kept {
                Kept::Missing => format!(
                    "{name} is missing; using the last line-up read from it. Find it again in \
                     the Media manager."
                ),
                Kept::Unreadable(why) => format!(
                    "{name} can't be used as it is now ({why}); using the last line-up read \
                     from it."
                ),
            },
            Status::Reading => format!("Reading {name}…"),
            Status::Arriving => format!("{name} is still on its way from the primary: {OWN}."),
            Status::Missing => {
                format!("{name} can't be found: {OWN}. Find it again in the Media manager.")
            }
            Status::Failed(why) => format!("{name} can't be used: {why}. {}.", capital(OWN)),
            Status::Read {
                profile,
                resolution,
                blend,
                black,
                kept: None,
            } => {
                let has = match (blend, black) {
                    (true, true) => ", with a blend and a black level",
                    (true, false) => ", with a blend",
                    (false, true) => ", with a black level",
                    (false, false) => ", no blend",
                };
                format!(
                    "Region {region} of {name}: {} × {} pixels, {} profile{has}.",
                    resolution.0,
                    resolution.1,
                    profile.words()
                )
            }
        }
    }

    /// Something is wrong (said in red), whether or not a last read is used.
    pub fn is_failure(&self) -> bool {
        matches!(
            self,
            Status::Failed(_)
                | Status::Missing
                | Status::NoFile
                | Status::Read { kept: Some(_), .. }
        )
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The displays' MPCDI files, read and baked.
pub struct MpcdiLive {
    /// Where its files are (`stage_live::locate`; a test's stand-in).
    pub locate: fn(&Path) -> Found,
    /// How often a file read is looked at for a change (a test's 0).
    pub watch_every: Duration,
    /// How its threads are started (a test's stand-in that fails).
    pub spawn: Spawn,
    files: BTreeMap<PathBuf, FileEntry>,
    bakes: HashMap<OutputId, BakeEntry>,
    look: Option<Receiver<Vec<(PathBuf, Stood)>>>,
    next_look: Option<Instant>,
    /// How each display's file stands, for its row.
    pub status: HashMap<OutputId, Status>,
    /// Each file's regions as read (id, label), for the region chooser.
    pub regions: BTreeMap<PathBuf, Vec<(String, String)>>,
    /// Said once: problems and notes for the log.
    pub said: Vec<String>,
}

impl Default for MpcdiLive {
    fn default() -> Self {
        MpcdiLive {
            locate: crate::stage_live::locate,
            watch_every: WATCH_EVERY,
            spawn,
            files: BTreeMap::new(),
            bakes: HashMap::new(),
            look: None,
            next_look: None,
            status: HashMap::new(),
            regions: BTreeMap::new(),
            said: Vec::new(),
        }
    }
}

impl MpcdiLive {
    /// A read or bake under way.
    pub fn busy(&self) -> bool {
        self.files.values().any(|f| f.loading.is_some())
            || self.bakes.values().any(|b| b.baking.is_some())
    }

    /// When the loop should come round: soon while a read, a bake or a look
    /// is under way, else for the next look.
    pub fn wake_at(&self, now: Instant) -> Option<Instant> {
        if self.busy() || self.look.is_some() {
            return Some(now + Duration::from_millis(50));
        }
        // (And for a retry.)
        let retries = self
            .files
            .values()
            .filter_map(|f| f.retry_at)
            .chain(self.bakes.values().filter_map(|b| b.retry_at));
        self.next_look.into_iter().chain(retries).min()
    }

    /// One pass: take reads and bakes that finished, start those due, and
    /// watch the files. `wants`: the windows here that would show their
    /// display's region. True when a display's map changed (a redraw).
    pub fn look_after(&mut self, show: &Show, wants: &[Want]) -> bool {
        self.look_after_at(show, wants, Instant::now())
    }

    /// The same at `now` (a test's own clock for the retries).
    pub fn look_after_at(&mut self, show: &Show, wants: &[Want], now: Instant) -> bool {
        // Every display with a file wants it read (its row says how it
        // stands, its regions are offered), on or off; only `wants` bake.
        let mut wanted: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
        for o in &show.outputs {
            if let Some(m) = &o.mpcdi
                && !m.path.as_os_str().is_empty()
            {
                let ids = wanted.entry(m.path.clone()).or_default();
                if !m.region.is_empty() {
                    ids.insert(m.region.clone());
                }
            }
        }
        self.files.retain(|p, _| wanted.contains_key(p));
        for (path, ids) in wanted {
            let e = self.files.entry(path.clone()).or_default();
            e.ids = ids;
            take_read(e, &path, now, &mut self.said);
            let has_all = match &e.read {
                Some(Ok((_, regions))) => e.ids.iter().all(|id| regions.contains_key(id)),
                Some(Err(_)) => true,
                None => false,
            };
            // Gone, or failed as it stands (a last read kept): read again
            // only once it changes (`watch`), never every pass.
            let gone = matches!(e.stood, Some(Stood::Arriving | Stood::Missing));
            let as_it_stands = e.kept.is_some();
            let retry = e.retry_at;
            let due = e.loading.is_none()
                && match retry {
                    // (Failed for a reason not of the file's: again in a while.)
                    Some(t) => now >= t,
                    None => e.stale || (!has_all && !gone && !as_it_stands) || e.stood.is_none(),
                };
            if due {
                start_read(e, &path, self.locate, self.spawn, now, &mut self.said);
            }
        }
        self.watch(now);
        let changed = self.bake(show, wants, now);
        self.statuses(show);
        changed
    }

    fn statuses(&mut self, show: &Show) {
        self.status.clear();
        self.regions.clear();
        for (path, e) in &self.files {
            if let Some(Ok((layout, _))) = &e.read {
                let one = layout.one_buffer();
                self.regions.insert(
                    path.clone(),
                    layout
                        .regions
                        .iter()
                        .map(|r| (r.id.clone(), r.label(one)))
                        .collect(),
                );
            }
        }
        for o in &show.outputs {
            let Some(m) = &o.mpcdi else { continue };
            if m.path.as_os_str().is_empty() {
                self.status.insert(o.id, Status::NoFile);
                continue;
            }
            let Some(e) = self.files.get(&m.path) else {
                continue;
            };
            let status = match (&e.read, &e.stood) {
                (None, Some(Stood::Missing)) => Status::Missing,
                (None, Some(Stood::Arriving)) => Status::Arriving,
                (None, _) => Status::Reading,
                (Some(Err(why)), _) => Status::Failed(why.clone()),
                (Some(Ok((layout, regions))), _) => {
                    if m.region.is_empty() {
                        Status::Failed(format!(
                            "no region is chosen (it has {})",
                            crate::mpcdi::region_list(layout)
                        ))
                    } else {
                        match regions.get(&m.region) {
                            // (A region the kept read didn't read: the file
                            // as it stands is the trouble.)
                            None => match &e.kept {
                                Some(Kept::Missing) => Status::Missing,
                                Some(Kept::Unreadable(why)) => Status::Failed(why.clone()),
                                None => Status::Reading,
                            },
                            Some(Err(why)) => Status::Failed(why.clone()),
                            Some(Ok(r)) => match self.bakes.get(&o.id) {
                                Some(b) if b.failed.is_some() && b.done.is_none() => {
                                    Status::Failed("its picture couldn't be made".into())
                                }
                                _ => Status::Read {
                                    profile: r.profile,
                                    resolution: r.region.resolution,
                                    blend: r.alpha.is_some(),
                                    black: r.beta.is_some(),
                                    kept: e.kept.clone().or_else(|| {
                                        e.kept_regions
                                            .get(&m.region)
                                            .map(|why| Kept::Unreadable(why.clone()))
                                    }),
                                },
                            },
                        }
                    }
                }
            };
            self.status.insert(o.id, status);
        }
    }

    /// The region `display` wants, as read now, if it is.
    fn region_of(&self, show: &Show, display: OutputId) -> Option<(PathBuf, u64, Arc<RegionMaps>)> {
        let m = show.mpcdi_of(display)?;
        let e = self.files.get(&m.path)?;
        // (A whole read kept while the file is missing or unreadable is
        // used: `FileEntry::kept`.)
        let Some(Ok((_, regions))) = &e.read else {
            return None;
        };
        let r = regions.get(&m.region)?.as_ref().ok()?;
        Some((m.path.clone(), e.serial, r.clone()))
    }

    /// Take bakes that finished and start those due. True when a map
    /// changed.
    fn bake(&mut self, show: &Show, wants: &[Want], now: Instant) -> bool {
        let before = self.bakes.len();
        self.bakes
            .retain(|id, _| wants.iter().any(|w| w.display == *id));
        let mut changed = before != self.bakes.len();
        for w in wants {
            let Some((path, serial, maps)) = self.region_of(show, w.display) else {
                // Not ready (or no longer): the display's own warp.
                changed |= self.bakes.remove(&w.display).is_some();
                continue;
            };
            let gamma = if w.gamma.is_finite() { w.gamma } else { 2.2 };
            let key: BakeKey = (
                path,
                serial,
                maps.region.id.clone(),
                w.size,
                gamma.to_bits(),
                w.content,
                w.feed,
            );
            let b = self.bakes.entry(w.display).or_default();
            if let Some((k, black, rx)) = &b.baking {
                match rx.try_recv() {
                    Ok(Some(map)) => {
                        b.done = Some((k.clone(), Arc::new(map), *black));
                        b.gpu = None;
                        b.failed = None;
                        b.baking = None;
                        changed = true;
                    }
                    Ok(None) | Err(TryRecvError::Disconnected) => {
                        self.said.push(format!(
                            "A display's MPCDI picture couldn't be made ({})",
                            k.2
                        ));
                        b.failed = Some(k.clone());
                        b.baking = None;
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            let current = b.done.as_ref().is_some_and(|(k, ..)| *k == key);
            let under_way = b.baking.as_ref().is_some_and(|(k, ..)| *k == key);
            let failed = b.failed.as_ref() == Some(&key);
            let waiting = b.retry_at.is_some_and(|t| now < t);
            if !current && !under_way && !failed && !waiting && b.baking.is_none() {
                let (tx, rx) = std::sync::mpsc::channel();
                let (size, content, feed) = (w.size, w.content, w.feed);
                let black = maps.beta.is_some();
                let spawned = (self.spawn)(
                    "mpcdi-bake",
                    Box::new(move || {
                        let said = tx.clone();
                        let _said = crate::crash::OnPanic(move || {
                            let _ = said.send(None);
                        });
                        let mut map = crate::mpcdi::bake(&maps, size, gamma, content);
                        map.feeds = vec![feed];
                        let _ = tx.send(Some(map));
                    }),
                );
                if spawned {
                    b.baking = Some((key, black, rx));
                    b.retry_at = None;
                    b.retries = 0;
                } else {
                    // Not the file's fault: tried again in a while, said once.
                    if b.retries == 0 {
                        self.said.push(format!(
                            "A display's MPCDI picture couldn't be started ({}); it is tried \
                             again",
                            key.2
                        ));
                    }
                    b.retries = b.retries.saturating_add(1);
                    b.retry_at = Some(retry_after(now, b.retries));
                }
            }
        }
        changed
    }

    /// Each wanted display's map, uploaded here once (the last bake is
    /// kept while a new one is made: a window resized keeps its picture
    /// stretched until the new one lands). Whether it has a black level.
    pub fn maps(&mut self, gpu: &crate::gpu::Gpu) -> HashMap<OutputId, (Arc<LensMap>, bool)> {
        let mut out = HashMap::new();
        for (id, b) in &mut self.bakes {
            let Some((key, cpu, black)) = &b.done else {
                continue;
            };
            if b.gpu.is_none() {
                let stamp = {
                    use std::hash::{Hash, Hasher};
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    key.hash(&mut h);
                    h.finish()
                };
                b.gpu = Some(Arc::new(LensMap::from_cpu(gpu, cpu, stamp)));
            }
            if let Some(m) = &b.gpu {
                out.insert(*id, (m.clone(), *black));
            }
        }
        out
    }

    /// The graphics device was lost: the maps on it go (the bakes stay).
    pub fn forget_gpu(&mut self) {
        for b in self.bakes.values_mut() {
            b.gpu = None;
        }
    }

    /// Take a look's answer (a file whose standing changed the same way
    /// twice in a row is read again; one that has come or gone at once),
    /// and start the next every `watch_every` while nothing is read.
    fn watch(&mut self, now: Instant) {
        if let Some(rx) = &self.look {
            match rx.try_recv() {
                Ok(stood) => {
                    self.look = None;
                    for (path, now_stood) in stood {
                        let Some(e) = self.files.get_mut(&path) else {
                            continue;
                        };
                        if e.loading.is_some() {
                            continue;
                        }
                        let was = e.stood.as_ref();
                        if was == Some(&now_stood) {
                            e.changed = None;
                        } else if !matches!(was, Some(Stood::Here(..)))
                            || e.changed.as_ref() == Some(&now_stood)
                        {
                            e.stale = true;
                            e.changed = None;
                        } else {
                            e.changed = Some(now_stood);
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.look = None,
            }
        }
        let watched: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|(_, e)| e.loading.is_none() && !e.stale && e.stood.is_some())
            .map(|(p, _)| p.clone())
            .collect();
        if watched.is_empty() {
            self.next_look = None;
            return;
        }
        if self.look.is_some() || self.next_look.is_some_and(|t| now < t) {
            return;
        }
        self.next_look = Some(now + self.watch_every);
        let (tx, rx) = std::sync::mpsc::channel();
        let locate = self.locate;
        let spawned = std::thread::Builder::new()
            .name("mpcdi-watch".into())
            .spawn(move || {
                let _said = crate::crash::OnPanic(|| {});
                let stood = watched
                    .into_iter()
                    .map(|p| {
                        let s = stood(&p, locate);
                        (p, s)
                    })
                    .collect();
                let _ = tx.send(stood);
            });
        if spawned.is_ok() {
            self.look = Some(rx);
        }
    }
}

/// A finished read of `e` taken in (at `now`); what to say of it goes in
/// `said`, once.
fn take_read(e: &mut FileEntry, path: &Path, now: Instant, said: &mut Vec<String>) {
    let Some((_, rx)) = &e.loading else {
        return;
    };
    let name = file_name(path);
    let (stood, read) = match rx.try_recv() {
        Ok(done) => done,
        Err(TryRecvError::Empty) => return,
        // (Its thread went without a word: as one that stopped before it
        // knew how the file stood.)
        Err(TryRecvError::Disconnected) => (None, Err("reading it stopped unexpectedly".into())),
    };
    e.loading = None;
    e.changed = None;
    let Some(stood) = stood else {
        // Not the file's fault (as far as is known): tried again in a
        // while, the last read kept, said once.
        let why = read.err().unwrap_or_default();
        stopped(e, &name, why, now, said);
        return;
    };
    e.retry_at = None;
    e.retries = 0;
    let had_whole = matches!(e.read, Some(Ok(_)));
    match (&stood, read) {
        // Here and read: what is used from now on.
        // A region that read whole before but can't be used now keeps its
        // last read (said on its displays' rows).
        (Stood::Here(..), Ok(mut read)) => {
            if e.kept.is_some() {
                // (Nothing to say: it reads again. What was last said may be
                // said again.)
                e.said = None;
            }
            let mut kept_regions = BTreeMap::new();
            for (id, r) in read.1.iter_mut() {
                let Err(why) = r else { continue };
                let before = match &e.read {
                    Some(Ok((_, old))) => old.get(id).and_then(|o| o.as_ref().ok()).cloned(),
                    _ => None,
                };
                match before {
                    Some(old) => {
                        e.say(
                            format!(
                                "The MPCDI file {name}'s region {id} can't be used as it is now \
                                 ({why}): the last line-up read from it is used"
                            ),
                            said,
                        );
                        kept_regions.insert(id.clone(), why.clone());
                        *r = Ok(old);
                    }
                    None => e.say(
                        format!("The MPCDI file {name}'s region {id} can't be used: {why}"),
                        said,
                    ),
                }
            }
            e.read = Some(Ok(read));
            e.kept = None;
            e.kept_regions = kept_regions;
            e.serial += 1;
        }
        // Here but can't be used as it is now: a whole read before is kept
        // (a display never drops to its own warp mid-show for a bad copy),
        // and the file read again once it changes.
        (Stood::Here(..), Err(why)) => {
            if had_whole {
                e.say(
                    format!(
                        "The MPCDI file {name} can't be used as it is now ({why}): the last \
                         line-up read from it is used"
                    ),
                    said,
                );
                e.kept = Some(Kept::Unreadable(why));
            } else {
                e.say(format!("The MPCDI file {name} can't be used: {why}"), said);
                e.read = Some(Err(why));
                e.serial += 1;
            }
        }
        // A new copy still on its way to a follower (the file replaced on
        // the primary): the last whole read is kept meanwhile; read again
        // once the copy is whole.
        (Stood::Arriving, _) => {
            if !had_whole {
                e.read = None;
            }
            e.kept = None;
        }
        // Gone: a whole read before is kept (said on the row), read again
        // when it is back; none, its own warp.
        (Stood::Missing, _) => {
            if had_whole {
                e.say(
                    format!(
                        "The MPCDI file {name} is missing: the last line-up read from it is used"
                    ),
                    said,
                );
                e.kept = Some(Kept::Missing);
            } else {
                e.read = None;
            }
        }
    }
    e.stood = Some(stood);
}

/// A read that couldn't be done for a reason not of the file's (its thread
/// wouldn't start, or stopped before it knew how the file stood): tried
/// again in a while, what was read before kept, said once.
fn stopped(e: &mut FileEntry, name: &str, why: String, now: Instant, said: &mut Vec<String>) {
    e.retries = e.retries.saturating_add(1);
    e.retry_at = Some(retry_after(now, e.retries));
    e.stale = false;
    if e.read.is_none() {
        e.read = Some(Err(why.clone()));
    }
    e.say(
        format!("The MPCDI file {name} couldn't be read ({why}); it is tried again"),
        said,
    );
}

/// Read `path`'s regions `e.ids` on a thread (started by `spawn`).
fn start_read(
    e: &mut FileEntry,
    path: &Path,
    locate: fn(&Path) -> Found,
    spawn: Spawn,
    now: Instant,
    said: &mut Vec<String>,
) {
    let (tx, rx) = std::sync::mpsc::channel::<Read>();
    let ids = e.ids.clone();
    let path = path.to_path_buf();
    let name = file_name(&path);
    let wanted = ids.clone();
    let spawned = spawn(
        "mpcdi-read",
        Box::new(move || {
            // Said if it panics: how the file stood if that was known by
            // then (a failure of the file as it stood: read again only once
            // it changes), else nothing known (tried again in a while).
            let known: Arc<std::sync::Mutex<Option<Stood>>> = Arc::default();
            let said = tx.clone();
            let as_it_stood = known.clone();
            let _said = crate::crash::OnPanic(move || {
                let stood = as_it_stood.lock().ok().and_then(|s| s.clone());
                let _ = said.send((stood, Err("reading it stopped unexpectedly".into())));
            });
            // How it stands just before it is read: a change while reading
            // is seen by a later look.
            let now = stood(&path, locate);
            if let Ok(mut k) = known.lock() {
                *k = Some(now.clone());
            }
            let Stood::Here(at, ..) = &now else {
                let _ = tx.send((Some(now), Err(String::new())));
                return;
            };
            // (A damaged file must never take the program down.)
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::mpcdi::read_regions(at, wanted.iter().map(String::as_str)).map(
                    |(layout, regions)| {
                        let regions = regions
                            .into_iter()
                            .map(|(id, r)| (id, r.map(Arc::new)))
                            .collect::<Regions>();
                        (Arc::new(layout), regions)
                    },
                )
            }))
            .unwrap_or_else(|_| Err("it looks damaged: it couldn't be read".into()));
            let _ = tx.send((Some(now), read));
        }),
    );
    if spawned {
        e.loading = Some((ids, rx));
        e.stale = false;
        e.changed = None;
        e.retry_at = None;
    } else {
        stopped(e, &name, "its thread wouldn't start".into(), now, said);
    }
}

/// A file's name, for a sentence.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
#[path = "mpcdi_live_tests.rs"]
mod tests;
