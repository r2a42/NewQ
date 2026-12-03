//! The primary's side: its show's files are served from where they are, never
//! copied. Each is checked against the size and time the manifest has before
//! it is sent; one that has changed is hashed again on a thread and a new
//! version of the manifest is made, which the receivers then fetch.

use super::http::{Provider, Served};
use super::manifest::{self, Entry, HashCache, HashError, Manifest, modified_ns};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Earlier versions still answered for (their files, while unchanged).
const OLDER_KEPT: usize = 5;

#[derive(Default)]
struct State {
    current: Option<Manifest>,
    older: VecDeque<Manifest>,
    /// Digest → the entries (newest version first) that have it.
    by_sha: HashMap<String, Vec<Entry>>,
}

struct Inner {
    state: Mutex<State>,
    cache: Arc<Mutex<HashCache>>,
    /// Paths being hashed again after a change (waiting or under way).
    rehashing: Mutex<HashSet<String>>,
    /// The changed paths waiting for the one rehash worker, and whether it
    /// runs: a render that rewrites thousands of frames is one queue and one
    /// thread, not a thread a file.
    queue: Mutex<(VecDeque<String>, bool)>,
    /// Versions published (tests count them).
    published: std::sync::atomic::AtomicU64,
    // ---- Take control (stage 5) ----
    /// A primary that was a follower before (it took control): its store,
    /// whose objects stand in for files the show names that aren't on this
    /// computer's disk.
    store: Mutex<Option<super::Store>>,
    /// The digests of entries taken from the store (`inherit`).
    inherited: Mutex<HashSet<String>>,
}

/// The primary's media, as served. Cheap to clone.
#[derive(Clone)]
pub struct Primary {
    inner: Arc<Inner>,
}

impl Primary {
    pub fn new(cache: Arc<Mutex<HashCache>>) -> Primary {
        Primary {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                cache,
                rehashing: Mutex::new(HashSet::new()),
                queue: Mutex::new((VecDeque::new(), false)),
                published: std::sync::atomic::AtomicU64::new(0),
                store: Mutex::new(None),
                inherited: Mutex::new(HashSet::new()),
            }),
        }
    }

    // ---- Take control (stage 5) ----

    /// The store of a computer that took control (None: files only where
    /// they are).
    pub fn set_store(&self, store: Option<super::Store>) {
        *self.inner.store.lock() = store;
    }

    pub fn store(&self) -> Option<super::Store> {
        self.inner.store.lock().clone()
    }

    /// A version made from the show's paths, with each file that isn't on
    /// this computer's disk taken from what the store knows of it (the old
    /// primary's digest, size and facts), so the other computers keep what
    /// they have. Also returns how many of those this computer hasn't the
    /// bytes of either (their cues show a card here; the others, which have
    /// them, play them).
    pub fn inherit(&self, m: Manifest) -> (Manifest, usize) {
        let Some(store) = self.store() else {
            return (m, 0);
        };
        let mut entries = m.entries.clone();
        let mut taken = 0;
        let mut lacking = 0;
        let mut inherited = self.inner.inherited.lock();
        for e in entries.iter_mut().filter(|e| e.missing && !e.library) {
            let Some(old) = store.find_latest(&e.path) else {
                continue;
            };
            e.size = old.size;
            e.sha256 = old.sha256.clone();
            e.modified = old.modified;
            e.facts = old.facts.clone();
            e.missing = false;
            inherited.insert(e.sha256.clone());
            taken += 1;
            if store.any_with(&e.sha256, e.size).is_none() {
                lacking += 1;
            }
        }
        drop(inherited);
        if taken == 0 {
            return (m, 0);
        }
        (Manifest::new(entries), lacking)
    }

    fn is_inherited(&self, sha: &str) -> bool {
        !sha.is_empty() && self.inner.inherited.lock().contains(sha)
    }

    /// The hash cache (shared with `Hashing` when the show changes).
    pub fn cache(&self) -> Arc<Mutex<HashCache>> {
        self.inner.cache.clone()
    }

    /// Make `m` the version served as current. The same id again changes
    /// nothing but the times it holds.
    pub fn publish(&self, m: Manifest) {
        let mut st = self.inner.state.lock();
        self.publish_in(&mut st, m);
    }

    fn publish_in(&self, st: &mut State, m: Manifest) {
        if let Some(old) = st.current.take()
            && old.id != m.id
        {
            st.older.retain(|o| o.id != old.id && o.id != m.id);
            st.older.push_front(old);
            st.older.truncate(OLDER_KEPT);
        }
        st.current = Some(m);
        index(st);
        self.inner
            .published
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Versions published so far.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn published(&self) -> u64 {
        self.inner
            .published
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn current(&self) -> Option<Manifest> {
        self.inner.state.lock().current.clone()
    }

    pub fn current_id(&self) -> Option<String> {
        self.inner
            .state
            .lock()
            .current
            .as_ref()
            .map(|m| m.id.clone())
    }

    /// Whether a changed file is being hashed again (a new version follows).
    pub fn catching_up(&self) -> bool {
        !self.inner.rehashing.lock().is_empty()
    }

    /// Look at every file of the current version (its size and time only) and
    /// hash again those that changed: an edit to a file every computer already
    /// has is noticed without anyone asking for it.
    pub fn check_files(&self) {
        let Some(cur) = self.current() else {
            return;
        };
        let mut changed = Vec::new();
        for e in &cur.entries {
            let now = std::fs::metadata(&e.path).ok().filter(|m| m.is_file());
            let same = match (&now, e.missing) {
                (None, true) => true,
                (Some(m), false) => m.len() == e.size && modified_ns(m) == e.modified,
                // Taken from the store: not on this disk, and that is no change.
                (None, false) => self.is_inherited(&e.sha256),
                _ => false,
            };
            if !same {
                changed.push(e.path.clone());
            }
        }
        // All of a round's changes together: one version for them.
        self.changed_all(changed);
    }

    /// `check_files` every `every` on a thread, until the `Watch` is dropped.
    pub fn watch(&self, every: std::time::Duration) -> Watch {
        let stop = Arc::new(AtomicBool::new(false));
        let (me, st) = (self.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("media-watch".into())
            .spawn(move || {
                let step = std::time::Duration::from_millis(100);
                let mut waited = std::time::Duration::ZERO;
                while !st.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(step);
                    waited += step;
                    if waited >= every {
                        waited = std::time::Duration::ZERO;
                        me.check_files();
                    }
                }
            })
            .ok();
        Watch { stop, thread }
    }

    /// Files of the show have changed: queue them for the one rehash worker
    /// (started if it isn't running), which publishes a version with their
    /// new digests (or marked missing).
    fn changed_all(&self, paths: Vec<String>) {
        let mut fresh: Vec<String> = Vec::new();
        {
            let mut r = self.inner.rehashing.lock();
            for p in paths {
                if r.insert(p.clone()) {
                    fresh.push(p);
                }
            }
        }
        if fresh.is_empty() {
            return;
        }
        let mut q = self.inner.queue.lock();
        q.0.extend(fresh);
        if q.1 {
            return;
        }
        q.1 = true;
        drop(q);
        let me = self.clone();
        let spawned = std::thread::Builder::new()
            .name("media-rehash".into())
            .spawn(move || {
                let me2 = me.clone();
                let _done = crate::crash::OnPanic(move || {
                    let mut q = me2.inner.queue.lock();
                    let left: Vec<String> = q.0.drain(..).collect();
                    q.1 = false;
                    drop(q);
                    let mut r = me2.inner.rehashing.lock();
                    for p in left {
                        r.remove(&p);
                    }
                    r.clear();
                });
                me.work();
            });
        if spawned.is_err() {
            let mut q = self.inner.queue.lock();
            let left: Vec<String> = q.0.drain(..).collect();
            q.1 = false;
            drop(q);
            let mut r = self.inner.rehashing.lock();
            for p in left {
                r.remove(&p);
            }
        }
    }

    /// The rehash worker: takes what is queued, a batch at a time, until the
    /// queue is empty.
    fn work(&self) {
        loop {
            let batch: Vec<String> = {
                let mut q = self.inner.queue.lock();
                if q.0.is_empty() {
                    q.1 = false;
                    return;
                }
                q.0.drain(..).collect()
            };
            let (looked, again) = self.look_all(&batch);
            self.apply(&looked);
            {
                let mut r = self.inner.rehashing.lock();
                for (p, _) in &looked {
                    r.remove(p);
                }
            }
            // Still being written: looked at again in the next batch.
            if !again.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(200));
                self.inner.queue.lock().0.extend(again);
            }
        }
    }

    /// Each file's size, time and digest, once it stays the same while it is
    /// read (one wait for the whole batch, not one a file); the files still
    /// being written are handed back. The hash cache is saved once.
    fn look_all(&self, batch: &[String]) -> (Vec<(String, Option<Looked>)>, Vec<String>) {
        let never = AtomicBool::new(false);
        let stat = |p: &str| {
            std::fs::metadata(p)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| (m.len(), modified_ns(&m)))
        };
        let mut out = Vec::new();
        let mut unknown: Vec<(String, (u64, u64))> = Vec::new();
        for p in batch {
            match stat(p) {
                None => out.push((p.clone(), None)),
                Some((size, modified)) => match self.inner.cache.lock().get(p, size, modified) {
                    Some(sha) => out.push((p.clone(), Some((size, modified, sha)))),
                    None => unknown.push((p.clone(), (size, modified))),
                },
            }
        }
        let mut again = Vec::new();
        if !unknown.is_empty() {
            // A file still being written is waited for, not read again and again.
            std::thread::sleep(std::time::Duration::from_millis(500));
            let mut put = false;
            for (p, (size, modified)) in unknown {
                if stat(&p) != Some((size, modified)) {
                    again.push(p);
                    continue;
                }
                match manifest::hash_file(std::path::Path::new(&p), &never, &mut |_| {}) {
                    Ok(sha) if stat(&p) == Some((size, modified)) => {
                        self.inner.cache.lock().put(&p, size, modified, &sha);
                        put = true;
                        out.push((p, Some((size, modified, sha))));
                    }
                    Ok(_) => again.push(p),
                    Err(HashError::Io(_)) => out.push((p, None)),
                    Err(HashError::Cancelled) => again.push(p),
                }
            }
            if put {
                let _ = self.inner.cache.lock().save();
            }
        }
        (out, again)
    }

    /// Put what was looked at into the current version and publish it, all
    /// under the one lock (two batches never undo each other's changes).
    fn apply(&self, looked: &[(String, Option<Looked>)]) {
        if looked.is_empty() {
            return;
        }
        let by_path: HashMap<&str, &Option<Looked>> =
            looked.iter().map(|(p, l)| (p.as_str(), l)).collect();
        let mut st = self.inner.state.lock();
        let Some(cur) = st.current.clone() else {
            return;
        };
        let mut entries = cur.entries.clone();
        let mut touched = false;
        for e in entries.iter_mut() {
            let Some(l) = by_path.get(e.path.as_str()) else {
                continue;
            };
            touched = true;
            // What was read from the file before isn't true of it now (the
            // media manager reads it again).
            if l.as_ref().is_none_or(|(_, _, sha)| *sha != e.sha256) {
                e.facts = None;
            }
            match l {
                Some((size, modified, sha)) => {
                    e.size = *size;
                    e.modified = *modified;
                    e.sha256 = sha.clone();
                    e.missing = false;
                }
                None => {
                    e.size = 0;
                    e.modified = 0;
                    e.sha256.clear();
                    e.missing = true;
                }
            }
        }
        if !touched {
            return;
        }
        let next = Manifest::new(entries);
        if next.id == cur.id {
            // Only times changed: the same version, with the new times.
            st.current = Some(next);
            index(&mut st);
        } else {
            self.publish_in(&mut st, next);
        }
    }
}

/// A file's size, time and digest.
type Looked = (u64, u64, String);

fn index(st: &mut State) {
    let mut by_sha: HashMap<String, Vec<Entry>> = HashMap::new();
    for m in st.current.iter().chain(st.older.iter()) {
        for e in m.present() {
            by_sha.entry(e.sha256.clone()).or_default().push(e.clone());
        }
    }
    st.by_sha = by_sha;
}

impl Provider for Primary {
    fn current_manifest(&self) -> Option<Manifest> {
        self.current()
    }

    fn manifest(&self, id: &str) -> Option<Manifest> {
        let st = self.inner.state.lock();
        st.current
            .iter()
            .chain(st.older.iter())
            .find(|m| m.id == id)
            .cloned()
    }

    fn object(&self, sha: &str) -> Served {
        let candidates = self
            .inner
            .state
            .lock()
            .by_sha
            .get(sha)
            .cloned()
            .unwrap_or_default();
        let mut changed = false;
        for e in candidates {
            let file = PathBuf::from(&e.path);
            match std::fs::metadata(&file) {
                Ok(m) if m.is_file() && m.len() == e.size && modified_ns(&m) == e.modified => {
                    return Served::File {
                        path: file,
                        size: e.size,
                    };
                }
                // Taken from the store (stage 5): its object, if it is here.
                Err(_) if self.is_inherited(&e.sha256) => {
                    if let Some(store) = self.store()
                        && let Some(key) = store.any_with(&e.sha256, e.size)
                    {
                        return Served::File {
                            path: store.object_path(&key),
                            size: e.size,
                        };
                    }
                }
                _ => {
                    // Changed or gone since the version was made.
                    changed = true;
                    self.changed_all(vec![e.path.clone()]);
                }
            }
        }
        if changed {
            Served::Changed
        } else {
            Served::NotHere
        }
    }
}

/// The primary's look at its files; dropping it stops the look.
pub struct Watch {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
