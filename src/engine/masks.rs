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
type Stood = Option<(u64, Option<std::time::SystemTime>)>;

fn stood(path: &Path) -> Stood {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    Some((m.len(), m.modified().ok()))
}

/// How often a read mask file is looked at for a change on disk.
const LOOK_EVERY: Duration = Duration::from_secs(2);

/// A mask file's picture, as read here.
#[derive(Default)]
pub struct MaskImage {
    /// The file as the cue names it (kept, so it isn't cloned each tick).
    named: PathBuf,
    /// The finder's generation when `named` was last looked for, and where
    /// it is here (Err: not here, and how it stands).
    seen: Option<(u64, Result<PathBuf, crate::net::media::Local>)>,
    /// The file here that `image` is (or `loader` is reading), as it stood.
    read: Option<(PathBuf, Stood)>,
    pub image: Option<Arc<RgbaImage>>,
    /// The file here `image` was read from.
    shown: Option<PathBuf>,
    /// Counts the pictures: the renderer uploads a new one when it changes.
    pub version: u64,
    loader: Option<Receiver<Result<RgbaImage, String>>>,
    /// A read that failed (or whose reader stopped): its file as it stood,
    /// and when. Tried again after `READ_AGAIN`, or at once if it changes.
    failed: Option<(PathBuf, Stood, Instant)>,
    /// The file a failed read was said of: said once for this cue's run.
    said: Option<PathBuf>,
    /// How the file here stands, and when that was looked at.
    now_stood: Stood,
    looked: Option<Instant>,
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
        // Where it is here, looked for again only when the finder's answers
        // may have changed (or the cue names another file).
        let generation = finder.map_or(0, |f| f.generation());
        if self.seen.as_ref().is_none_or(|(g, _)| *g != generation) {
            let answer = match finder {
                Some(f) => match f.local(file) {
                    crate::net::media::Local::Here(p) => Ok(p),
                    other => Err(other),
                },
                None => Ok(file.to_path_buf()),
            };
            self.seen = Some((generation, answer));
            self.looked = None;
        }
        // What the reader came back with.
        if let Some(rx) = &self.loader {
            let failed = match rx.try_recv() {
                Ok(Ok(img)) => {
                    self.image = Some(Arc::new(img));
                    self.shown = self.read.as_ref().map(|(p, _)| p.clone());
                    self.version += 1;
                    self.failed = None;
                    self.loader = None;
                    None
                }
                Ok(Err(e)) => Some(e),
                Err(crossbeam_channel::TryRecvError::Empty) => None,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    Some("its reader stopped".to_string())
                }
            };
            if let Some(e) = failed {
                self.loader = None;
                if let Some((p, s)) = self.read.take() {
                    if self.said.as_ref() != Some(&p) {
                        said.push(format!("its mask file {} can't be read: {e}", p.display()));
                        self.said = Some(p.clone());
                    }
                    self.failed = Some((p, s, now));
                }
            }
        }
        let Some((_, answer)) = &self.seen else {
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
        // How it stands on disk, looked at now and then: a changed file is
        // read again (the old picture stays until the new one is read).
        if self
            .looked
            .is_none_or(|t| now.saturating_duration_since(t) >= LOOK_EVERY)
        {
            self.looked = Some(now);
            self.now_stood = stood(here);
        }
        let current = self
            .read
            .as_ref()
            .is_some_and(|(p, s)| p == here && *s == self.now_stood);
        let failed_lately = self.failed.as_ref().is_some_and(|(p, s, at)| {
            p == here && *s == self.now_stood && now.saturating_duration_since(*at) < READ_AGAIN
        });
        if !current && !failed_lately && self.loader.is_none() {
            if self.shown.as_ref().is_some_and(|p| p != here) {
                // Another file: the old picture doesn't stand for it.
                self.image = None;
            }
            self.read = Some((here.clone(), self.now_stood));
            self.loader = Some(read_on_thread(here.clone()));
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

/// Read a mask file (PNG or JPEG) on a thread, at most `MASK_MOST` either
/// way.
fn read_on_thread(path: PathBuf) -> Receiver<Result<RgbaImage, String>> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let spawned = std::thread::Builder::new()
        .name("mask-reader".into())
        .spawn(move || {
            let _said = crate::crash::OnPanic(|| log::warn!("reading a mask file stopped"));
            let _ = tx.send(read_mask(&path));
        });
    if let Err(e) = spawned {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = tx.send(Err(format!("could not start reading it: {e}")));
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
/// layer's matte and not drawn. A cue can't be its own matte; two cues that
/// name each other (a show file can hold that) are neither's matte (said at
/// GO, `matte_trouble`). A matte showing a card (its file not here yet)
/// counts as not there, and isn't drawn either; a layer showing a card still
/// keeps its matte off the display.
pub fn find_mattes(layers: &mut [LayerRef<'_>]) {
    let names = |l: &LayerRef<'_>| l.mix.mask.matte_cue().filter(|m| *m != l.cue);
    if !layers.iter().any(|l| names(l).is_some()) {
        return;
    }
    // Who names whom; cycles of two are left out.
    let pairs: Vec<(CueId, CueId)> = layers
        .iter()
        .filter_map(|l| Some((l.cue, names(l)?)))
        .collect();
    let cycle = |a: CueId, b: CueId| pairs.contains(&(b, a));
    let wants: Vec<CueId> = pairs
        .iter()
        .filter(|(a, b)| !cycle(*a, *b))
        .map(|p| p.1)
        .collect();
    let found: Vec<Option<u64>> = layers
        .iter()
        .map(|l| {
            let m = names(l).filter(|m| !cycle(l.cue, *m))?;
            layers
                .iter()
                .filter(|o| o.cue == m && !o.carded)
                .map(|o| o.instance)
                .max()
        })
        .collect();
    for (l, m) in layers.iter_mut().zip(found) {
        l.matte = m;
        l.is_matte = wants.contains(&l.cue);
    }
}

/// What is wrong with a cue's track matte, said at GO: a cue that isn't in
/// the show, or one that takes this cue as its matte (neither masks).
pub fn matte_trouble(show: &Show, cue: &Cue) -> Option<String> {
    let m = cue.kind.media()?.mask.matte_cue()?;
    let Some(matte) = show.cue(m) else {
        return Some("its track matte cue isn't in the show any more: nothing of it shows".into());
    };
    let back = matte.kind.media().and_then(|mm| mm.mask.matte_cue());
    (back == Some(cue.id) && m != cue.id).then(|| {
        format!(
            "it and cue {} take each other as track mattes: neither masks the other",
            matte.number
        )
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
