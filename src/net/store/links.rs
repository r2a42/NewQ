//! Image sequences on a computer that takes its media from a primary
//! (`media::sequence`, `net::media::local_sequence`). FFmpeg's `image2` reads
//! numbered files in one folder; a store keeps objects by their digest. So,
//! once every frame is a whole, verified object (R20), the frames are put
//! together in a folder of their own, `<store>/sequences/<key>/`, each a hard
//! link to its object (a copy where a link can't be made, as on exFAT), under
//! its own name. The key is a digest of the pattern, the first number and the
//! objects, so a new version of a frame is a new folder.
//!
//! - A folder is made on a thread, under a `.part-` name, and renamed whole:
//!   no partial folder is ever read. Two notes go in it: `.objects` (the
//!   objects, in frame order) and, for one with copies, `.copied` (their
//!   bytes).
//! - A folder already on the disk (made before a restart) is trusted only
//!   once each frame is found to be the same file as its object (the same
//!   inode on Unix; elsewhere the same length and times), or, for copies, of
//!   the same length; else it is made again. Until then the sequence is
//!   "on its way".
//! - When the store removes an object (a tidy-up, a wrong size, a failed
//!   check), every folder holding it is forgotten and removed from the disk,
//!   so a damaged frame never plays on and replaced frames' bytes don't stay
//!   alive outside the store. `tidy` (with the store's `gc`) removes the
//!   folders whose objects aren't kept any more, and broken-off `.part-`
//!   folders.
//! - A folder that couldn't be made is tried again only after `RETRY_AFTER`,
//!   and said in the log once.

use crate::media::sequence::Pattern;
use crate::net::media::{Local, Transfer};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a folder that couldn't be made waits before it is tried again.
pub const RETRY_AFTER: Duration = Duration::from_secs(10);

const OBJECTS_NOTE: &str = ".objects";
const COPIED_NOTE: &str = ".copied";

#[derive(Clone, Debug)]
enum State {
    Making,
    Made { copied: u64 },
    Failed { at: Instant },
}

struct Entry {
    objects: Arc<Vec<PathBuf>>,
    state: State,
    warned: bool,
}

/// The sequences' folders of one store (or of the temporary folder).
pub struct Links {
    root: PathBuf,
    entries: Mutex<HashMap<PathBuf, Entry>>,
    /// Folders being made or checked now (tests wait for them).
    busy: std::sync::atomic::AtomicUsize,
}

/// While a sequence's folder is being made or checked: on its way, nearly.
pub fn making() -> Local {
    Local::Transferring(Transfer {
        done: 99,
        total: 100,
        eta_secs: None,
        known: true,
    })
}

impl Links {
    pub fn new(root: PathBuf) -> Arc<Links> {
        Arc::new(Links {
            root,
            entries: Mutex::new(HashMap::new()),
            busy: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the frames `objects` of the sequence `file` (its pattern), from
    /// number `start`, are together: `Here` once its folder is made or
    /// checked; meanwhile on its way (and the work is started on a thread).
    /// From memory: nothing here waits on the disk.
    pub fn ask(self: &Arc<Self>, file: &Path, start: u32, objects: &[PathBuf]) -> Local {
        use sha2::{Digest, Sha256};
        let Some(pattern) = crate::media::sequence::pattern_of(file) else {
            return Local::NotFound;
        };
        let mut h = Sha256::new();
        h.update(pattern.name().as_bytes());
        h.update(start.to_le_bytes());
        for o in objects {
            h.update(b"\n");
            h.update(o.to_string_lossy().as_bytes());
        }
        let key = crate::net::store::manifest::hex(&h.finalize()[..16]);
        let dir = self.root.join(&key);
        let here = Local::Here(dir.join(pattern.name()));
        let mut map = self.entries.lock();
        let warned = match map.get(&dir) {
            Some(Entry {
                state: State::Made { .. },
                ..
            }) => return here,
            Some(Entry {
                state: State::Making,
                ..
            }) => return making(),
            Some(Entry {
                state: State::Failed { at },
                warned,
                ..
            }) => {
                if at.elapsed() < RETRY_AFTER {
                    return making();
                }
                *warned
            }
            None => false,
        };
        let objects = Arc::new(objects.to_vec());
        map.insert(
            dir.clone(),
            Entry {
                objects: objects.clone(),
                state: State::Making,
                warned,
            },
        );
        drop(map);
        self.busy.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let me = self.clone();
        let d = dir.clone();
        let spawned = std::thread::Builder::new()
            .name("sequence-links".into())
            .spawn(move || {
                let (me2, d2) = (me.clone(), d.clone());
                let _said = crate::crash::OnPanic(move || {
                    me2.settled(&d2, Err("stopped unexpectedly".into()));
                });
                let made = ensure(&d, &pattern, start, &objects).map_err(|e| e.to_string());
                me.settled(&d, made);
            });
        if spawned.is_err() {
            self.settled(&dir, Err("no thread".into()));
        }
        making()
    }

    fn settled(&self, dir: &Path, made: Result<u64, String>) {
        let mut map = self.entries.lock();
        if let Some(e) = map.get_mut(dir)
            && matches!(e.state, State::Making)
        {
            match made {
                Ok(copied) => e.state = State::Made { copied },
                Err(why) => {
                    if !e.warned {
                        log::warn!(
                            "media: the frames of an image sequence couldn't be put together in \
                             {} ({why}); tried again every {} s",
                            dir.display(),
                            RETRY_AFTER.as_secs()
                        );
                    }
                    e.warned = true;
                    e.state = State::Failed { at: Instant::now() };
                }
            }
        }
        drop(map);
        self.busy.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Folders being made or checked now.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn busy(&self) -> usize {
        self.busy.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The store removed `object`: every folder holding it is forgotten and
    /// removed (a folder being read by FFmpeg where that can't be, as on
    /// Windows, stays on the disk, forgotten, and is checked before it is
    /// trusted again).
    pub fn forget(&self, object: &Path) {
        let gone: Vec<PathBuf> = {
            let mut map = self.entries.lock();
            let gone: Vec<PathBuf> = map
                .iter()
                .filter(|(_, e)| e.objects.iter().any(|o| o == object))
                .map(|(d, _)| d.clone())
                .collect();
            for d in &gone {
                map.remove(d);
            }
            gone
        };
        for d in gone {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// Remove the folders whose objects aren't all `kept` any more, and the
    /// broken-off `.part-` folders (none is being made: `busy`). Returns the
    /// folders removed and the bytes of copies freed.
    pub fn tidy(&self, kept: &dyn Fn(&Path) -> bool) -> (usize, u64) {
        let Ok(rd) = std::fs::read_dir(&self.root) else {
            return (0, 0);
        };
        let (mut n, mut bytes) = (0, 0);
        for e in rd.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                if name.contains(".part-")
                    && self.busy() == 0
                    && std::fs::remove_dir_all(&path).is_ok()
                {
                    n += 1;
                }
                continue;
            }
            let objects = read_objects_note(&path);
            let keep = objects
                .as_ref()
                .is_some_and(|o| !o.is_empty() && o.iter().all(|p| kept(p)));
            if keep {
                continue;
            }
            // (Being made now: not this tidy-up's.)
            if matches!(
                self.entries.lock().get(&path).map(|e| &e.state),
                Some(State::Making)
            ) {
                continue;
            }
            let copied = copied_note(&path);
            if std::fs::remove_dir_all(&path).is_ok() {
                self.entries.lock().remove(&path);
                n += 1;
                bytes += copied;
            }
        }
        (n, bytes)
    }

    /// Remove every broken-off `.part-` folder (at the start, when nothing is
    /// being made).
    pub fn clear_parts(&self) {
        if let Ok(rd) = std::fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') && name.contains(".part-") {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    /// The bytes of the copies in the folders made (frames that couldn't be
    /// hard-linked): disk the store's objects don't account for.
    pub fn copied_bytes(&self) -> u64 {
        self.entries
            .lock()
            .values()
            .map(|e| match e.state {
                State::Made { copied } => copied,
                _ => 0,
            })
            .sum()
    }
}

fn read_objects_note(dir: &Path) -> Option<Vec<PathBuf>> {
    let text = std::fs::read_to_string(dir.join(OBJECTS_NOTE)).ok()?;
    Some(text.lines().map(PathBuf::from).collect())
}

fn copied_note(dir: &Path) -> u64 {
    std::fs::read_to_string(dir.join(COPIED_NOTE))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0)
}

/// Whether `a` (in a folder) is the file `b` (an object): the same inode on
/// Unix; elsewhere the same length and times (a hard link shares them, a
/// new object fetched again under the same name hasn't them).
pub fn same_file(a: &Path, b: &Path) -> bool {
    let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        x.dev() == y.dev() && x.ino() == y.ino()
    }
    #[cfg(not(unix))]
    {
        x.len() == y.len()
            && x.modified().ok() == y.modified().ok()
            && x.created().ok() == y.created().ok()
    }
}

/// Whether the folder `dir` holds these frames, each its object (a copy: of
/// its object's length and time).
fn holds(dir: &Path, pattern: &Pattern, start: u32, objects: &[PathBuf]) -> bool {
    if read_objects_note(dir).as_deref() != Some(objects) {
        return false;
    }
    let copies = dir.join(COPIED_NOTE).is_file();
    objects.iter().enumerate().all(|(i, o)| {
        let name = dir.join(pattern.frame_name(start + i as u32));
        if same_file(&name, o) {
            return true;
        }
        copies
            && match (std::fs::metadata(&name), std::fs::metadata(o)) {
                (Ok(x), Ok(y)) => x.len() == y.len() && x.modified().ok() == y.modified().ok(),
                _ => false,
            }
    })
}

/// Make sure `dir` holds the frames (checked, else made again). The bytes of
/// copies in it.
fn ensure(dir: &Path, pattern: &Pattern, start: u32, objects: &[PathBuf]) -> std::io::Result<u64> {
    if dir.is_dir() {
        if holds(dir, pattern, start, objects) {
            return Ok(copied_note(dir));
        }
        // A frame changed, gone or damaged since: made again.
        std::fs::remove_dir_all(dir)?;
    }
    let parent = dir.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = parent.join(format!(
        ".{}.part-{}-{}",
        dir.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let filled = (|| {
        let mut copied = 0u64;
        for (i, o) in objects.iter().enumerate() {
            let name = tmp.join(pattern.frame_name(start + i as u32));
            if std::fs::hard_link(o, &name).is_err() {
                copied += std::fs::copy(o, &name)?;
            }
        }
        let list: Vec<String> = objects
            .iter()
            .map(|o| o.to_string_lossy().into_owned())
            .collect();
        std::fs::write(tmp.join(OBJECTS_NOTE), list.join("\n"))?;
        if copied > 0 {
            std::fs::write(tmp.join(COPIED_NOTE), copied.to_string())?;
        }
        Ok::<u64, std::io::Error>(copied)
    })();
    let copied = match filled {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };
    match std::fs::rename(&tmp, dir) {
        Ok(()) => Ok(copied),
        // Made meanwhile by another (the same frames): that one, if it holds them.
        Err(_) if dir.is_dir() && holds(dir, pattern, start, objects) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(copied_note(dir))
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "newq_links_{name}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Ask until the answer is `Here` (the folder is made on a thread).
    fn here(l: &Arc<Links>, file: &Path, start: u32, objects: &[PathBuf]) -> PathBuf {
        let t0 = Instant::now();
        loop {
            if let Local::Here(p) = l.ask(file, start, objects) {
                return p;
            }
            assert!(t0.elapsed() < Duration::from_secs(20), "never made");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn objects(d: &Path, n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| {
                let o = d.join(format!("objects/{i:02x}obj.png"));
                std::fs::create_dir_all(o.parent().unwrap()).unwrap();
                std::fs::write(&o, format!("frame {i}")).unwrap();
                o
            })
            .collect()
    }

    #[test]
    fn a_folder_on_the_disk_is_trusted_only_when_each_frame_is_its_object() {
        let d = scratch("trust");
        let objs = objects(&d, 3);
        let file = Path::new("/show/shot_%04d.png");
        let l = Links::new(d.join("sequences"));
        let at = here(&l, file, 1, &objs);
        let dir = at.parent().unwrap().to_path_buf();
        assert!(same_file(&dir.join("shot_0002.png"), &objs[1]));
        // After a restart (a new registry) the folder is checked, then used.
        let l = Links::new(d.join("sequences"));
        assert_eq!(here(&l, file, 1, &objs), at);
        // An object damaged and fetched again under the same name: the old
        // file in the folder is not it any more, so the folder is made again.
        std::fs::remove_file(&objs[1]).unwrap();
        std::fs::write(&objs[1], "frame 1 again").unwrap();
        let l = Links::new(d.join("sequences"));
        assert_eq!(here(&l, file, 1, &objs), at);
        assert_eq!(
            std::fs::read_to_string(dir.join("shot_0002.png")).unwrap(),
            "frame 1 again"
        );
        // A frame deleted by hand from the folder: noticed, made again.
        std::fs::remove_file(dir.join("shot_0003.png")).unwrap();
        let l = Links::new(d.join("sequences"));
        here(&l, file, 1, &objs);
        assert!(dir.join("shot_0003.png").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_removed_object_takes_its_folders_with_it_and_tidy_keeps_only_the_kept() {
        let d = scratch("forget");
        let objs = objects(&d, 3);
        let file = Path::new("/show/shot_%04d.png");
        let l = Links::new(d.join("sequences"));
        let at = here(&l, file, 1, &objs);
        let dir = at.parent().unwrap().to_path_buf();
        // The store removes an object: the folder goes, from memory and disk.
        l.forget(&objs[2]);
        assert!(!dir.exists());
        assert!(
            !l.ask(file, 1, &objs).is_here(),
            "checked or made again first"
        );
        here(&l, file, 1, &objs);
        // A leftover part and a folder of objects no longer kept are tidied.
        std::fs::create_dir_all(d.join("sequences/.abc.part-1-2")).unwrap();
        let other = objects(&d.join("old"), 2);
        let old = here(&l, Path::new("/show/old_%02d.png"), 1, &other);
        let keep: Vec<PathBuf> = objs.clone();
        let (n, _) = l.tidy(&|p: &Path| keep.iter().any(|k| k == p));
        assert_eq!(n, 2);
        assert!(!old.parent().unwrap().exists());
        assert!(dir.exists(), "the kept sequence stays");
        assert!(!d.join("sequences/.abc.part-1-2").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_that_cant_be_made_waits_before_it_is_tried_again() {
        let d = scratch("retry");
        // Its objects aren't there: neither a link nor a copy can be made.
        let objs = vec![d.join("nowhere/a.png"), d.join("nowhere/b.png")];
        let file = Path::new("/show/s_%d.png");
        let l = Links::new(d.join("sequences"));
        assert!(!l.ask(file, 1, &objs).is_here());
        let t0 = Instant::now();
        while l.busy() > 0 {
            assert!(t0.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(2));
        }
        // Failed: asked again at once, nothing is started.
        assert!(!l.ask(file, 1, &objs).is_here());
        assert_eq!(l.busy(), 0, "no new attempt within RETRY_AFTER");
        let _ = std::fs::remove_dir_all(&d);
    }
}
