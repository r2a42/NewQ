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

/// A mask file's picture, as read here.
#[derive(Default)]
pub struct MaskImage {
    /// The file as the cue names it, the finder's generation when it was
    /// looked for, and where it is here (None: not here, or not whole yet).
    seen: Option<(PathBuf, u64, Option<PathBuf>)>,
    /// The file here that `image` is (or `loader` is reading).
    read: Option<PathBuf>,
    pub image: Option<Arc<RgbaImage>>,
    /// Counts the pictures: the renderer uploads a new one when it changes.
    pub version: u64,
    loader: Option<Receiver<Result<RgbaImage, String>>>,
    /// A read that failed, and when: tried again after `READ_AGAIN`.
    failed: Option<(PathBuf, Instant)>,
}

impl CueMix {
    /// Take the cue's settings now; start reading its mask file where it
    /// is here when that changed. Returns what to say of a file that
    /// couldn't be read (once a read).
    pub fn follow(
        &mut self,
        m: &MediaCue,
        finder: Option<&Arc<dyn crate::net::media::Finder>>,
        now: Instant,
    ) -> Option<String> {
        self.blend = m.blend;
        if self.mask != m.mask {
            self.mask = m.mask.clone();
        }
        let file = match self.mask.picture.as_ref().map(|p| &p.from) {
            Some(MaskFrom::File(f)) if !f.as_os_str().is_empty() => Some(f.clone()),
            _ => None,
        };
        self.image.follow(file, finder, now)
    }
}

impl MaskImage {
    fn follow(
        &mut self,
        file: Option<PathBuf>,
        finder: Option<&Arc<dyn crate::net::media::Finder>>,
        now: Instant,
    ) -> Option<String> {
        let Some(file) = file else {
            *self = MaskImage {
                version: self.version,
                ..Default::default()
            };
            return None;
        };
        // Where it is here, looked for again only when the finder's answers
        // may have changed (or the cue names another file).
        let generation = finder.map_or(0, |f| f.generation());
        let here = match &self.seen {
            Some((f, g, here)) if *f == file && *g == generation => here.clone(),
            _ => {
                let here = match finder {
                    Some(f) => f.local(&file).here().map(Path::to_path_buf),
                    None => Some(file.clone()),
                };
                self.seen = Some((file, generation, here.clone()));
                here
            }
        };
        let mut said = None;
        if let Some(rx) = &self.loader {
            match rx.try_recv() {
                Ok(Ok(img)) => {
                    self.loader = None;
                    self.image = Some(Arc::new(img));
                    self.version += 1;
                    self.failed = None;
                }
                Ok(Err(e)) => {
                    self.loader = None;
                    if let Some(p) = &self.read {
                        said = Some(format!("its mask file {} can't be read: {e}", p.display()));
                        self.failed = Some((p.clone(), now));
                    }
                    self.read = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.loader = None;
                    self.read = None;
                }
            }
        }
        let Some(here) = here else {
            // Not here (yet): nothing shows through it.
            self.image = None;
            self.read = None;
            self.loader = None;
            return said;
        };
        let failed_lately = self
            .failed
            .as_ref()
            .is_some_and(|(p, at)| *p == here && now.saturating_duration_since(*at) < READ_AGAIN);
        if self.read.as_ref() != Some(&here) && !failed_lately {
            if self.read.is_some() {
                // Another file: the old picture doesn't stand for it.
                self.image = None;
            }
            self.read = Some(here.clone());
            self.loader = Some(read_on_thread(here));
        }
        said
    }

    /// Whether its picture is read (a cue whose mask file isn't shows
    /// nothing through it).
    pub fn is_ready(&self) -> bool {
        self.image.is_some()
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
/// layer's matte and not drawn. A cue can't be its own matte.
pub fn find_mattes(layers: &mut [LayerRef<'_>]) {
    let wants: Vec<CueId> = layers
        .iter()
        .filter_map(|l| l.mix.mask.matte_cue().filter(|m| *m != l.cue))
        .collect();
    if wants.is_empty() {
        return;
    }
    let latest = |cue: CueId, layers: &[LayerRef<'_>]| {
        layers
            .iter()
            .filter(|l| l.cue == cue)
            .map(|l| l.instance)
            .max()
    };
    let found: Vec<Option<u64>> = layers
        .iter()
        .map(|l| {
            let m = l.mix.mask.matte_cue().filter(|m| *m != l.cue)?;
            latest(m, layers)
        })
        .collect();
    for (l, m) in layers.iter_mut().zip(found) {
        l.matte = m;
        l.is_matte = wants.contains(&l.cue);
    }
}

/// A cue's mix when it has none (for layers made by hand: tests, cards).
#[cfg(test)]
pub fn no_mix() -> &'static CueMix {
    static NONE: std::sync::LazyLock<CueMix> = std::sync::LazyLock::new(CueMix::default);
    &NONE
}

#[cfg(test)]
#[path = "masks_tests.rs"]
mod tests;
