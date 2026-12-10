//! A playing picture cue's blend mode and masks (`show::masks`), copied from
//! its cue each tick (so an edit shows at once), and its mask file's picture,
//! read on a thread from where this computer has the file (R20: through the
//! show network's finder, `net::media::local_path`; a file on its way is not
//! read until it is here and whole).
//!
//! While a mask file isn't read (on its way, missing, or being read) the cue
//! is drawn as masked by nothing there: it shows nothing (all of it with the
//! mask inverted), never its picture unmasked. `Engine::layers` then finds a
//! track matte's layer on the same display.

use super::*;
use crate::show::{BlendMode, CueMask, MaskFrom};

/// The largest a mask picture is kept, either way: a larger file is scaled
/// down (a mask is soft, and 4096 is a 4K display's width).
pub const MASK_MOST: u32 = 4096;
/// A mask file that couldn't be read is tried again after this long.
const READ_AGAIN: Duration = Duration::from_secs(5);

/// A playing cue's blend mode and masks.
#[derive(Default)]
pub struct CueMix {
    pub blend: BlendMode,
    pub mask: CueMask,
    /// Its mask file's picture.
    pub image: MaskImage,
}

/// How a file stood when it was looked at: its length and when it was last
/// written (None: not there).
pub(super) type Stood = Option<(u64, Option<std::time::SystemTime>)>;

/// How a file is looked at: a stat (tests put in one that blocks). Always
/// on a thread of its own, never on the engine's tick: a share gone away
/// can hold a stat for as long as its mount waits.
pub(super) type Look = fn(&Path) -> Stood;

pub(super) fn stood(path: &Path) -> Stood {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    Some((m.len(), m.modified().ok()))
}

/// How often a read mask file is looked at for a change on disk.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// How often a mask file not here yet is asked about again (its card's
/// percentage), as the own file's card is (`cards::CARD_EVERY`).
const AWAY_EVERY: Duration = Duration::from_millis(1000);

/// What a reader sends back: how the file stood, and its picture.
type Read = (Stood, Result<Arc<RgbaImage>, String>);

/// A mask file's picture, as read here.
pub struct MaskImage {
    /// The file as the cue names it (kept, so it isn't cloned each tick).
    named: PathBuf,
    /// The finder's generation when `named` was last looked for, when, and
    /// where it is here (Err: not here, and how it stands).
    seen: Option<(u64, Instant, Result<PathBuf, crate::net::media::Local>)>,
    /// The file here that `image` is (or `loader` is reading), as it stood.
    read: Option<(PathBuf, Stood)>,
    pub image: Option<Arc<RgbaImage>>,
    /// The file here `image` was read from.
    shown: Option<PathBuf>,
    /// Counts the pictures: the renderer uploads a new one when it changes.
    pub version: u64,
    pub(super) loader: Option<Receiver<Read>>,
    /// A read that failed (or whose reader stopped): its file as it stood,
    /// when, and why. Tried again after `READ_AGAIN`, or at once if it
    /// changes.
    failed: Option<(PathBuf, Stood, Instant, String)>,
    /// The file a failed read was said of: said once for this cue's run.
    said: Option<PathBuf>,
    /// How the file here stands, as last looked at (None: not yet), the
    /// look under way, and when it began.
    now_stood: Option<Stood>,
    looking: Option<Receiver<Stood>>,
    looked: Option<Instant>,
    look: Look,
    /// Not on this computer yet (a show network): a card shows in the
    /// cue's place (`Engine::tend_mask_cards`), said once.
    pub away: Option<crate::net::media::Local>,
    said_away: bool,
    /// The card: what it says, and its picture once drawn.
    pub(super) card_said: Option<crate::net::media::words::Card>,
    pub(super) card: Option<(Arc<RgbaImage>, u64)>,
    pub(super) card_pending: Option<Receiver<Result<RgbaImage, String>>>,
    /// Reads started (tests).
    #[cfg(test)]
    pub(super) reads: u32,
}

impl Default for MaskImage {
    fn default() -> Self {
        MaskImage {
            named: PathBuf::new(),
            seen: None,
            read: None,
            image: None,
            shown: None,
            version: 0,
            loader: None,
            failed: None,
            said: None,
            now_stood: None,
            looking: None,
            looked: None,
            look: stood,
            away: None,
            said_away: false,
            card_said: None,
            card: None,
            card_pending: None,
            #[cfg(test)]
            reads: 0,
        }
    }
}

impl CueMix {
    /// Take the cue's settings now; start reading its mask file where it
    /// is here when that changed. Returns what to say (once each).
    pub fn follow(
        &mut self,
        m: &MediaCue,
        finder: Option<&Arc<dyn crate::net::media::Finder>>,
        now: Instant,
    ) -> Vec<String> {
        self.blend = m.blend;
        if self.mask != m.mask {
            self.mask = m.mask.clone();
        }
        let file = match self.mask.picture.as_ref().map(|p| &p.from) {
            Some(MaskFrom::File(f)) if !f.as_os_str().is_empty() => Some(f.as_path()),
            _ => None,
        };
        self.image.follow(file, finder, now)
    }

    /// Taken from the preloads at GO: what its read came to is said then
    /// (a preload says nothing).
    pub fn taken_at_go(mut self) -> CueMix {
        self.image.said = None;
        self.image.said_away = false;
        self
    }
}

impl MaskImage {
    fn follow(
        &mut self,
        file: Option<&Path>,
        finder: Option<&Arc<dyn crate::net::media::Finder>>,
        now: Instant,
    ) -> Vec<String> {
        let mut said = Vec::new();
        let Some(file) = file else {
            *self = MaskImage {
                version: self.version,
                look: self.look,
                #[cfg(test)]
                reads: self.reads,
                ..Default::default()
            };
            return said;
        };
        if self.named != file {
            self.named = file.to_path_buf();
            self.seen = None;
            self.said_away = false;
        }
        // Where it is here, looked for again when the finder's answers may
        // have changed (or the cue names another file), and while it isn't
        // here, every `AWAY_EVERY` (its card's percentage).
        let generation = finder.map_or(0, |f| f.generation());
        let ask = match &self.seen {
            None => true,
            Some((g, at, answer)) => {
                *g != generation
                    || answer.is_err() && now.saturating_duration_since(*at) >= AWAY_EVERY
            }
        };
        if ask {
            let answer = match finder {
                Some(f) => match f.local(file) {
                    crate::net::media::Local::Here(p) => Ok(p),
                    other => Err(other),
                },
                None => Ok(file.to_path_buf()),
            };
            if !matches!((&self.seen, &answer), (Some((_, _, Ok(a))), Ok(b)) if a == b) {
                self.looked = None;
                self.now_stood = None;
            }
            self.seen = Some((generation, now, answer));
        }
        // What the reader came back with.
        if let Some(rx) = &self.loader {
            let got = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(crossbeam_channel::TryRecvError::Empty) => None,
                // (As the file stands as far as is known: not tried again
                // at once, as a changed file would be.)
                Err(crossbeam_channel::TryRecvError::Disconnected) => Some((
                    self.now_stood.unwrap_or(None),
                    Err("its reader stopped".to_string()),
                )),
            };
            if let Some((s, result)) = got {
                self.loader = None;
                let path = self.read.take().map(|r| r.0);
                match (result, path) {
                    (Ok(img), Some(p)) => {
                        self.image = Some(img);
                        self.version += 1;
                        self.failed = None;
                        self.read = Some((p.clone(), s));
                        self.shown = Some(p);
                        if self.now_stood.is_none() {
                            self.now_stood = Some(s);
                            self.looked = Some(now);
                        }
                    }
                    (Err(e), Some(p)) => self.failed = Some((p, s, now, e)),
                    _ => {}
                }
            }
        }
        // How it stands on disk, looked at now and then on a thread.
        if let Some(rx) = &self.looking {
            match rx.try_recv() {
                Ok(s) => {
                    self.now_stood = Some(s);
                    self.looking = None;
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.looking = None,
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }
        let Some((_, _, answer)) = &self.seen else {
            return said;
        };
        let here = match answer {
            Ok(here) => here,
            Err(local) => {
                // Not here yet: its card shows in the cue's place.
                self.image = None;
                self.read = None;
                self.loader = None;
                if self.away.as_ref() != Some(local) {
                    self.away = Some(local.clone());
                }
                if !self.said_away {
                    self.said_away = true;
                    said.push(format!(
                        "its mask file {} isn't on this computer yet: a card shows in its \
                         place until it is",
                        file.display()
                    ));
                }
                return said;
            }
        };
        self.away = None;
        self.card = None;
        self.card_said = None;
        self.card_pending = None;
        // A failed read is said once a run (and again at GO for one that
        // failed while preloaded: `taken_at_go`).
        if let Some((p, _, _, e)) = &self.failed
            && self.said.as_ref() != Some(p)
        {
            said.push(format!("its mask file {} can't be read: {e}", p.display()));
            self.said = Some(p.clone());
        }
        if self.looking.is_none()
            && self.loader.is_none()
            && self.read.is_some()
            && self
                .looked
                .is_none_or(|t| now.saturating_duration_since(t) >= LOOK_EVERY)
        {
            self.looked = Some(now);
            self.looking = Some(look_on_thread(here.clone(), self.look));
        }
        let current = self
            .read
            .as_ref()
            .is_some_and(|(p, s)| p == here && self.now_stood.is_none_or(|n| n == *s));
        let failed_lately = self.failed.as_ref().is_some_and(|(p, s, at, _)| {
            p == here
                && self.now_stood.is_none_or(|n| n == *s)
                && now.saturating_duration_since(*at) < READ_AGAIN
        });
        if !current && !failed_lately && self.loader.is_none() {
            if self.shown.as_ref().is_some_and(|p| p != here) {
                // Another file: the old picture doesn't stand for it.
                self.image = None;
            }
            self.read = Some((here.clone(), None));
            self.loader = Some(read_on_thread(here.clone(), self.look));
            #[cfg(test)]
            {
                self.reads += 1;
            }
        }
        said
    }

    /// Whether its picture is read (a cue whose mask file isn't shows
    /// nothing through it).
    pub fn is_ready(&self) -> bool {
        self.image.is_some()
    }

    /// The card shown in the cue's place while its mask file isn't here.
    pub fn card(&self) -> Option<(&Arc<RgbaImage>, u64)> {
        self.away.as_ref()?;
        self.card.as_ref().map(|(i, v)| (i, *v))
    }

    /// Look at files with `look` (tests: one that blocks).
    #[cfg(test)]
    pub(super) fn set_look(&mut self, look: Look) {
        self.look = look;
    }
}

impl Engine {
    /// Draw (on a thread) and take up the cards of cues whose mask file
    /// isn't on this computer yet: the same card a cue whose own file isn't
    /// here shows (`cards.rs`).
    pub(super) fn tend_mask_cards(&mut self) {
        let black = !self.transfer_cards;
        let mut due: Vec<(u64, crate::net::media::words::Card, Option<OutputId>)> = Vec::new();
        for a in &mut self.active {
            let im = &mut a.mix.image;
            if let Some(rx) = &im.card_pending {
                match rx.try_recv() {
                    Ok(Ok(img)) => {
                        let v = im.card.as_ref().map_or(1, |c| c.1 + 1);
                        im.card = Some((Arc::new(img), v));
                        im.card_pending = None;
                    }
                    Ok(Err(_)) | Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        im.card_pending = None;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                }
            }
            let Some(local) = &im.away else {
                continue;
            };
            let text = crate::net::store::paths::path_text(&im.named);
            let Some(card) = crate::net::media::words::card(&text, local) else {
                continue;
            };
            if im.card_said.as_ref() != Some(&card) && im.card_pending.is_none() {
                let output = match &a.kind {
                    ActiveKind::Image(i) => i.output,
                    ActiveKind::Video(v) => v.output,
                    _ => None,
                };
                due.push((a.instance, card, output));
            }
        }
        for (instance, card, output) in due {
            let size = self.output_size(output);
            if let Some(a) = self.active.iter_mut().find(|a| a.instance == instance) {
                a.mix.image.card_said = Some(card.clone());
                a.mix.image.card_pending = Some(cards::draw_card_on_thread(card, size, black));
            }
        }
    }
}

impl Engine {
    /// Read the mask files of the cues being got ready (`update_preload`'s
    /// `wanted`) ahead of GO, so a preloaded cue is masked from its first
    /// frame; let go of those no longer wanted.
    pub(super) fn preload_masks(&mut self, show: &Show, wanted: &[CueId]) {
        self.mask_preloads.retain(|id, _| wanted.contains(id));
        let finder = self.media_finder.clone().or_else(crate::net::media::finder);
        let now = Instant::now();
        for id in wanted {
            let Some(m) = show
                .cue(*id)
                .and_then(|c| c.kind.media())
                .filter(|m| m.mask.file().is_some())
            else {
                self.mask_preloads.remove(id);
                continue;
            };
            // (What can't be read is said when the cue starts.)
            let _ = self
                .mask_preloads
                .entry(*id)
                .or_default()
                .follow(m, finder.as_ref(), now);
        }
    }
}

/// Look at how a file stands, on a thread.
fn look_on_thread(path: PathBuf, look: Look) -> Receiver<Stood> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let _ = std::thread::Builder::new()
        .name("mask-look".into())
        .spawn(move || {
            let _ = tx.send(look(&path));
        });
    rx
}

/// The mask pictures read here, by file and how it stood: cues sharing a
/// mask file share its picture (one copy however many use it).
static READ_PICTURES: std::sync::Mutex<Vec<ReadPicture>> = std::sync::Mutex::new(Vec::new());

/// A picture read (by file and how it stood), while any cue holds it.
type ReadPicture = ((PathBuf, Stood), std::sync::Weak<RgbaImage>);

/// Read a mask file (PNG or JPEG) on a thread, at most `MASK_MOST` either
/// way: how it stood (looked at there, by `look`), and its picture, shared
/// with any other cue's read of the same file as it stood.
fn read_on_thread(path: PathBuf, look: Look) -> Receiver<Read> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let spawned = std::thread::Builder::new()
        .name("mask-reader".into())
        .spawn(move || {
            let _said = crate::crash::OnPanic(|| log::warn!("reading a mask file stopped"));
            let s = look(&path);
            let key = (path.clone(), s);
            let kept = {
                let mut c = READ_PICTURES.lock().unwrap_or_else(|e| e.into_inner());
                c.retain(|(_, w)| w.strong_count() > 0);
                c.iter()
                    .find(|(k, _)| *k == key)
                    .and_then(|(_, w)| w.upgrade())
            };
            let result = match kept {
                Some(img) => Ok(img),
                None => read_mask(&path).map(|img| {
                    let img = Arc::new(img);
                    READ_PICTURES
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((key, Arc::downgrade(&img)));
                    img
                }),
            };
            let _ = tx.send((s, result));
        });
    if let Err(e) = spawned {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = tx.send((None, Err(format!("could not start reading it: {e}"))));
        return rx;
    }
    rx
}

/// A mask file's picture as 8-bit RGBA, scaled down to `MASK_MOST` if it
/// is larger.
pub fn read_mask(path: &Path) -> Result<RgbaImage, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let (w, h) = (img.width(), img.height());
    let img = if w.max(h) > MASK_MOST {
        let s = MASK_MOST as f32 / w.max(h) as f32;
        img.resize_exact(
            ((w as f32 * s).round() as u32).max(1),
            ((h as f32 * s).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok(RgbaImage {
        width: rgba.width(),
        height: rgba.height(),
        data: rgba.into_raw(),
        depth: crate::media::video::ImageDepth::Eight,
    })
}

/// Find each layer's track matte among the layers of one display (bottom to
/// top): the latest instance of the cue it names, which is then another
/// layer's matte and not drawn. Cues in a ring (a cue naming itself, two
/// naming each other, or more round: a show file can hold that) are drawn
/// plain, none of them a matte (`LayerRef::matte_cycle`; said at GO,
/// `matte_trouble`). A matte showing a card (its file not here yet) counts
/// as not there, and isn't drawn either; a layer showing a card still keeps
/// its matte off the display.
pub fn find_mattes(layers: &mut [LayerRef<'_>]) {
    let names = |l: &LayerRef<'_>| l.mix.mask.matte_cue();
    if !layers.iter().any(|l| names(l).is_some()) {
        return;
    }
    // Who names whom, and who is in a ring.
    let pairs: Vec<(CueId, CueId)> = layers
        .iter()
        .filter_map(|l| Some((l.cue, names(l)?)))
        .collect();
    let next = |c: CueId| pairs.iter().find(|p| p.0 == c).map(|p| p.1);
    let ringed: Vec<CueId> = pairs
        .iter()
        .filter(|(a, b)| crate::show::masks::would_cycle_by(next, *a, *b))
        .map(|p| p.0)
        .collect();
    let wants: Vec<CueId> = pairs
        .iter()
        .filter(|(a, b)| !ringed.contains(a) && !ringed.contains(b))
        .map(|p| p.1)
        .collect();
    let found: Vec<Option<u64>> = layers
        .iter()
        .map(|l| {
            // (A cue of a ring is drawn plain: no one's matte.)
            let m = names(l).filter(|m| !ringed.contains(&l.cue) && !ringed.contains(m))?;
            layers
                .iter()
                .filter(|o| o.cue == m && !o.carded)
                .map(|o| o.instance)
                .max()
        })
        .collect();
    for (l, m) in layers.iter_mut().zip(found) {
        l.matte = m;
        l.matte_cycle = ringed.contains(&l.cue);
        l.is_matte = !l.matte_cycle && wants.contains(&l.cue);
    }
}

/// What is wrong with a cue's track matte, said at GO: a cue that isn't in
/// the show, or a ring of mattes it is in (drawn plain).
pub fn matte_trouble(show: &Show, cue: &Cue) -> Option<String> {
    let m = cue.kind.media()?.mask.matte_cue()?;
    let Some(matte) = show.cue(m) else {
        return Some("its track matte cue isn't in the show any more: nothing of it shows".into());
    };
    show.matte_would_cycle(cue.id, m).then(|| {
        if m == cue.id {
            "it takes itself as its track matte: it is drawn without one".to_string()
        } else {
            format!(
                "its track matte (cue {}) comes back round to it: the cues of that ring are \
                 drawn without their track mattes",
                matte.number
            )
        }
    })
}

/// A cue's mix when it has none (layers made by hand in tests).
#[cfg(test)]
pub fn no_mix() -> &'static CueMix {
    static NONE: std::sync::LazyLock<CueMix> = std::sync::LazyLock::new(CueMix::default);
    &NONE
}

#[cfg(test)]
#[path = "masks_tests.rs"]
mod tests;
