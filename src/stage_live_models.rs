//! Model screens' files (`SurfaceShape::Model`) as the app keeps them from
//! pass to pass: read on a "model-load" thread as the venue is (every file
//! through `locate`, so on a show network's computer only whole, checked
//! copies: R20), a file at a time for all the screens made of it, kept by
//! what was read (`ModelKey`), read again when its files change on disk
//! (two looks in a row agreeing, `WATCH_EVERY`), when the screens wanting it
//! change, or, after a failure, when the media change (`media_generation`).
//! What was read goes into `LoadedModels`, whose `key` is in the scene's
//! key: a model landing makes the scene, and so the maps, once again.

use super::{ARRIVING_LOOK, Stamp, WATCH_EVERY, media_generation, stamp_of, venue_file_list};
use crate::stage3d::load::{Found, Unread, read_model_file};
use crate::stage3d::model::{self, ModelChecks, ModelStatus};
use crate::stage3d::{LoadedModel, LoadedModels, ModelKey, Stage3d};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

/// Each screen's model as read, or why not.
type Built = BTreeMap<ModelKey, Result<(Arc<LoadedModel>, ModelChecks), String>>;

/// What a load thread hands back: the file's files, how they stood, and
/// each key read (or why the file wasn't).
type LoadDone = (Arc<Vec<PathBuf>>, Stamp, Result<Built, Unread>);

/// One model file, and the screens made of it.
#[derive(Default)]
struct FileEntry {
    /// The screens' keys wanted of it this pass.
    keys: BTreeSet<ModelKey>,
    /// Its files as last read, and how they stood: watched for a change.
    files: Option<(Arc<Vec<PathBuf>>, Stamp)>,
    /// What was last read (kept while it is read again).
    built: Built,
    loading: Option<(BTreeSet<ModelKey>, Receiver<LoadDone>)>,
    /// The keys a read failed for, why, and the media generation then.
    failed: Option<(BTreeSet<ModelKey>, String, u64)>,
    /// Still on its way from the primary: looked at again then.
    arriving: Option<Instant>,
    /// What the last look found when not as read.
    changed: Option<Stamp>,
    /// Changed on disk and rested: read again.
    stale: bool,
}

pub(super) struct ModelsState {
    /// Where its files are (`stage_live::locate`; a test's stand-in).
    pub locate: fn(&Path) -> Found,
    files: BTreeMap<PathBuf, FileEntry>,
    /// What was read, for the scenes.
    pub loaded: Arc<LoadedModels>,
    /// How each screen's model stands, for its row.
    pub status: BTreeMap<ModelKey, ModelStatus>,
    /// A look at every file read under way, and when the next is due.
    look: Option<Receiver<Vec<(PathBuf, Stamp)>>>,
    pub next_look: Option<Instant>,
}

impl Default for ModelsState {
    fn default() -> Self {
        ModelsState {
            locate: super::locate,
            files: BTreeMap::new(),
            loaded: Arc::new(LoadedModels::default()),
            status: BTreeMap::new(),
            look: None,
            next_look: None,
        }
    }
}

impl ModelsState {
    /// A load under way.
    pub fn busy(&self) -> bool {
        self.files.values().any(|f| f.loading.is_some())
    }

    /// When the loop should come round for the models: a file on its way
    /// looked at again, and while `watching` (something shows the stage, as
    /// for the venue's) a look's answer taken and the next look.
    pub fn wake_at(&self, watching: bool) -> Option<Instant> {
        let mut at = self.files.values().filter_map(|f| f.arriving).min();
        let mut take = |t: Instant| at = Some(at.map_or(t, |a| a.min(t)));
        if watching && self.look.is_some() {
            take(Instant::now() + std::time::Duration::from_millis(50));
        } else if watching && let Some(t) = self.next_look {
            take(t);
        }
        at
    }

    /// One pass: take what loads finished, start those due, watch the files
    /// read. True when what was read (`loaded`) changed.
    pub fn look_after(&mut self, stage: &Stage3d, say: &mut Vec<super::Said>) -> bool {
        let now = Instant::now();
        let mut wanted: BTreeMap<PathBuf, BTreeSet<ModelKey>> = BTreeMap::new();
        for k in stage.model_keys() {
            if !k.path.as_os_str().is_empty() {
                wanted.entry(k.path.clone()).or_default().insert(k);
            }
        }
        let before = self.files.len();
        self.files.retain(|p, _| wanted.contains_key(p));
        let mut changed = before != self.files.len();
        let generation = media_generation();
        for (path, keys) in wanted {
            let e = self.files.entry(path.clone()).or_default();
            // Screens no longer wanting what was read let it go.
            let had = e.built.len();
            e.built.retain(|k, _| keys.contains(k));
            changed |= had != e.built.len();
            e.keys = keys;
            changed |= take_load(e, say);
            let complete = e.keys.iter().all(|k| e.built.contains_key(k));
            let failed = !e.stale
                && e.failed
                    .as_ref()
                    .is_some_and(|(k, _, g)| *k == e.keys && *g == generation);
            let wait = e.arriving.is_some_and(|t| now < t);
            let due = (!complete || e.stale) && e.loading.is_none() && !failed && !wait;
            if due {
                if (self.locate)(&path) == Found::Arriving {
                    e.arriving = Some(now + ARRIVING_LOOK);
                } else {
                    e.arriving = None;
                    start_load(e, &path, self.locate);
                }
            }
        }
        self.status = self.statuses(generation);
        self.watch(now);
        if changed {
            let mut read = BTreeMap::new();
            for e in self.files.values() {
                for (k, b) in &e.built {
                    if let Ok((m, _)) = b {
                        read.insert(k.clone(), m.clone());
                    }
                }
            }
            self.loaded = Arc::new(LoadedModels { read });
        }
        changed
    }

    fn statuses(&self, generation: u64) -> BTreeMap<ModelKey, ModelStatus> {
        let mut out = BTreeMap::new();
        for e in self.files.values() {
            for k in &e.keys {
                let status = match e.built.get(k) {
                    // Read (a new read of a changed file keeps it meanwhile).
                    Some(Ok((_, checks))) => ModelStatus::Read(checks.clone()),
                    Some(Err(why)) => ModelStatus::Failed(why.clone()),
                    None if e.loading.is_some() => ModelStatus::Loading,
                    None if e.arriving.is_some() => ModelStatus::Arriving,
                    None => match &e.failed {
                        Some((_, why, g)) if *g == generation => ModelStatus::Failed(why.clone()),
                        _ => ModelStatus::Loading,
                    },
                };
                out.insert(k.clone(), status);
            }
        }
        out
    }

    /// Take a look's answer (a file read whose files changed twice the same
    /// way is `stale`), and start the next every `WATCH_EVERY` while nothing
    /// is being read.
    fn watch(&mut self, now: Instant) {
        if let Some(rx) = &self.look {
            match rx.try_recv() {
                Ok(stamps) => {
                    self.look = None;
                    for (path, stamp) in stamps {
                        let Some(e) = self.files.get_mut(&path) else {
                            continue;
                        };
                        if e.loading.is_some() {
                            continue;
                        }
                        match &e.files {
                            Some((_, read)) if *read != stamp => {
                                if e.changed.as_ref() == Some(&stamp) {
                                    e.stale = true;
                                    e.changed = None;
                                } else {
                                    e.changed = Some(stamp);
                                }
                            }
                            _ => e.changed = None,
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.look = None,
            }
        }
        let watched: Vec<(PathBuf, Arc<Vec<PathBuf>>)> = self
            .files
            .iter()
            .filter(|(_, e)| e.loading.is_none() && !e.stale)
            .filter_map(|(p, e)| Some((p.clone(), e.files.as_ref()?.0.clone())))
            .collect();
        if watched.is_empty() {
            self.next_look = None;
            return;
        }
        if self.look.is_some() || self.next_look.is_some_and(|t| now < t) {
            return;
        }
        self.next_look = Some(now + WATCH_EVERY);
        let (tx, rx) = std::sync::mpsc::channel();
        let locate = self.locate;
        let spawned = std::thread::Builder::new()
            .name("model-watch".into())
            .spawn(move || {
                let stamps = watched
                    .into_iter()
                    .map(|(p, files)| (p, stamp_of(&files, &locate)))
                    .collect();
                let _ = tx.send(stamps);
            });
        if spawned.is_ok() {
            self.look = Some(rx);
        }
    }
}

/// A finished load of `e` taken in. True when what was read
/// changed.
fn take_load(e: &mut FileEntry, say: &mut Vec<super::Said>) -> bool {
    let Some((keys, rx)) = &e.loading else {
        return false;
    };
    let (files, stamp, result) = match rx.try_recv() {
        Ok(done) => done,
        Err(TryRecvError::Empty) => return false,
        // The thread ended without an answer: a failure, said once, not
        // started again every pass.
        Err(TryRecvError::Disconnected) => {
            let why = "it couldn't be read".to_string();
            say.push(super::Said::Problem(format!(
                "A screen's model didn't load: {why}"
            )));
            e.failed = Some((keys_of(&e.loading), why, media_generation()));
            e.loading = None;
            return false;
        }
    };
    let keys = keys.clone();
    e.loading = None;
    e.changed = None;
    match result {
        Ok(built) => {
            for b in built.values() {
                if let Err(why) = b {
                    say.push(super::Said::Problem(format!(
                        "A screen's model didn't load: {why}"
                    )));
                }
            }
            e.files = Some((files, stamp));
            e.built = built;
            e.failed = None;
            e.arriving = None;
            true
        }
        Err(Unread::Failed(why)) => {
            say.push(super::Said::Problem(format!(
                "A screen's model didn't load: {why}"
            )));
            e.files = Some((files, stamp));
            e.failed = Some((keys, why, media_generation()));
            // What was read before goes: the file is not what it was.
            let had = !e.built.is_empty();
            e.built.clear();
            had
        }
        Err(Unread::Arriving) => {
            e.files = None;
            e.arriving = Some(Instant::now() + ARRIVING_LOOK);
            false
        }
    }
}

fn keys_of(loading: &Option<(BTreeSet<ModelKey>, Receiver<LoadDone>)>) -> BTreeSet<ModelKey> {
    loading.as_ref().map(|(k, _)| k.clone()).unwrap_or_default()
}

/// Read `path` for `e`'s screens on a thread.
fn start_load(e: &mut FileEntry, path: &Path, locate: fn(&Path) -> Found) {
    let (tx, rx) = std::sync::mpsc::channel();
    let keys = e.keys.clone();
    let path = path.to_path_buf();
    let wanted = keys.clone();
    let spawned = std::thread::Builder::new()
        .name("model-load".into())
        .spawn(move || {
            // A panic here is said as a failure (not a read started again
            // every pass).
            let said = tx.clone();
            let _said = crate::crash::OnPanic(move || {
                let _ = said.send((
                    Arc::new(Vec::new()),
                    Stamp::new(),
                    Err(Unread::Failed("reading it stopped unexpectedly".into())),
                ));
            });
            // How its files stand just before they are read: a change while
            // reading is seen later.
            let files = venue_file_list(&path, &locate);
            let stamp = stamp_of(&files, &locate);
            let name = super::file_name(&path);
            // (A damaged file must never take the program down.)
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                read_model_file(&path, &locate).map(|file| {
                    wanted
                        .iter()
                        .map(|k| {
                            let m = model::loaded_model(&file, k, &name)
                                .map(|(m, checks)| (Arc::new(m), checks));
                            (k.clone(), m)
                        })
                        .collect::<Built>()
                })
            }))
            .unwrap_or_else(|_| {
                Err(Unread::Failed(format!(
                    "{name} looks damaged: it couldn't be read."
                )))
            });
            let _ = tx.send((Arc::new(files), stamp, read));
        });
    match spawned {
        Ok(_) => {
            e.loading = Some((keys, rx));
            e.stale = false;
            e.changed = None;
        }
        Err(err) => {
            e.failed = Some((keys, err.to_string(), media_generation()));
            e.stale = false;
        }
    }
}
