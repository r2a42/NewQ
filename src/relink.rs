//! Finding a show's media again after it has moved, and gathering it in one place.
//!
//! A show remembers where each media file was. Moved to another machine, or
//! with the media in a different folder, those places are gone. These
//! functions list what is missing, find it again by name in a folder you point
//! at, and copy a show's media into one folder so the show can travel.
//!
//! The 3D stage's venue model (`Show::stage3d.venue`, a file of its own, not a
//! sample) is one of the show's files too: found and relinked like a cue's.
//! The files it reads beside it (`load::venue_files`: a glTF's buffers and
//! pictures, an OBJ's materials and textures) are listed as missing but can't
//! be pointed elsewhere: the model names them, so they belong beside it, and
//! copying the media together takes them along in their own folders.
//!
//! The 3D stage's screens made of a model file (`SurfaceShape::Model`) are
//! the show's files in the same way, each file once however many screens
//! use it: found, relinked and copied as the venue's model is, with the
//! files each reads beside it. A screen made of one of the venue's own
//! objects names the venue's file: it is listed with the venue, and follows
//! the venue when the venue is relinked (else its object would come back in
//! the venue, and the screen would read a file that is gone).

use crate::media::sequence;
use crate::show::{CueId, MediaCue, Show};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How deep into a folder the search goes.
const MAX_DEPTH: usize = 12;

/// What is looked for by name for a cue's media: its file, or (an image
/// sequence, `media::sequence`) its first frame. A sequence is otherwise
/// known by its pattern, its `file`: that is what is missing (in the check's
/// set) and what `apply` moves, so a picture cue of the same first frame is
/// never taken for it.
pub fn sought(m: &MediaCue) -> PathBuf {
    m.probe_file()
}

/// Whether a cue's media is there, looked at as a file is (on the main
/// loop: no folder is listed): a sequence's first and last frames. The
/// check on its thread (`refresh_missing`, `sequence::Listing`) looks at
/// every frame.
pub fn is_there(m: &MediaCue) -> bool {
    match m.sequence_here() {
        Some(seq) => {
            let s = seq.safe();
            [s.start, s.start + s.count - 1]
                .iter()
                .all(|n| sequence::frame_path(&m.file, *n).is_some_and(|p| p.is_file()))
        }
        None => m.file.is_file(),
    }
}

/// Every cue whose media file isn't there, with what to look for (a
/// sequence's first frame).
pub fn missing(show: &Show) -> Vec<(CueId, PathBuf)> {
    show.cues
        .iter()
        .filter_map(|c| {
            let m = c.kind.linked_media()?;
            (!m.file.as_os_str().is_empty() && !is_there(m)).then(|| (c.id, sought(m)))
        })
        .collect()
}

/// The same, from a set of files already known to be missing (the control
/// window keeps one up to date on a thread), so nothing is looked at here.
pub fn missing_among(show: &Show, gone: &HashSet<PathBuf>) -> Vec<(CueId, PathBuf)> {
    show.cues
        .iter()
        .filter_map(|c| {
            let m = c.kind.linked_media()?;
            gone.contains(&m.file).then(|| (c.id, sought(m)))
        })
        .collect()
}

/// The templates' files (a text template's font; no other template keeps
/// one) that no cue uses, each once: a file a cue uses too is counted and
/// listed as the cue's.
pub fn template_files(show: &Show) -> Vec<PathBuf> {
    let cues: HashSet<&Path> = show
        .cues
        .iter()
        .filter_map(|c| c.kind.linked_media())
        .map(|m| m.file.as_path())
        .collect();
    let mut v: Vec<PathBuf> = show
        .templates
        .iter()
        .filter_map(|t| t.kind.linked_media())
        .map(|m| m.file.clone())
        .filter(|f| !f.as_os_str().is_empty() && !cues.contains(f.as_path()))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Of those, the ones in a set already known to be missing.
pub fn templates_missing_among(show: &Show, gone: &HashSet<PathBuf>) -> Vec<PathBuf> {
    template_files(show)
        .into_iter()
        .filter(|f| gone.contains(f))
        .collect()
}

/// The 3D stage's venue model, if the show has one that is a file (not a
/// sample).
pub fn venue_model(show: &Show) -> Option<&Path> {
    show.stage3d
        .venue
        .as_ref()
        .filter(|v| v.sample.is_none() && !v.path.as_os_str().is_empty())
        .map(|v| v.path.as_path())
}

/// The files the venue model reads beside it, as last listed (on a thread:
/// listing reads the model), with how the model stood then, so they are
/// listed again only when it changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VenueSide {
    model: PathBuf,
    stood: Option<(u64, Option<std::time::SystemTime>)>,
    pub files: Vec<PathBuf>,
}

impl VenueSide {
    /// For the model at `model`: `old` while the model is as it was, else
    /// listed again (reads the model: never on the main thread).
    pub fn for_model(old: VenueSide, model: &Path) -> VenueSide {
        let stood = std::fs::metadata(model)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| (m.len(), m.modified().ok()));
        if old.model == model && old.stood == stood {
            return old;
        }
        VenueSide {
            model: model.to_path_buf(),
            stood,
            files: if stood.is_some() {
                crate::stage3d::load::venue_files(model)
            } else {
                Vec::new()
            },
        }
    }
}

/// The venue's files the show uses: its model first, then (if `side` was
/// listed for this model) the files it reads beside it. Empty with no venue
/// model.
pub fn venue_files(show: &Show, side: &VenueSide) -> Vec<PathBuf> {
    let Some(model) = venue_model(show) else {
        return Vec::new();
    };
    let mut v = vec![model.to_path_buf()];
    if side.model == model {
        v.extend(side.files.iter().filter(|f| *f != model).cloned());
    }
    v
}

/// Of `venue_files`, those in `gone` (the control window's check).
pub fn venue_missing_among(show: &Show, side: &VenueSide, gone: &HashSet<PathBuf>) -> Vec<PathBuf> {
    venue_files(show, side)
        .into_iter()
        .filter(|f| gone.contains(f))
        .collect()
}

/// Every file that can be found again and isn't there: the cues', the
/// venue model and the model screens' models (not the files beside them:
/// they can't be pointed elsewhere). Each once.
pub fn missing_files(show: &Show) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = missing(show).into_iter().map(|m| m.1).collect();
    // A template's file (a text template's font) is looked for too.
    v.extend(
        show.templates
            .iter()
            .filter_map(|t| t.kind.linked_media())
            .filter(|m| !m.file.as_os_str().is_empty() && !is_there(m))
            .map(sought),
    );
    if let Some(model) = venue_model(show)
        && !model.is_file()
    {
        v.push(model.to_path_buf());
    }
    v.extend(
        screen_model_paths(show)
            .into_iter()
            .filter(|m| !m.is_file()),
    );
    v.extend(show.mpcdi_paths().into_iter().filter(|m| !m.is_file()));
    v.extend(mask_paths(show).into_iter().filter(|m| !m.is_file()));
    v.extend(variant_paths(show).into_iter().filter(|m| !m.is_file()));
    v.sort();
    v.dedup();
    v
}

/// Every mask file the cues and templates name (`show::masks`), each once:
/// the cues' first, in their order.
pub fn mask_paths(show: &Show) -> Vec<PathBuf> {
    // A file a cue (or template) plays or uses as its font is listed, found
    // and counted as that: once.
    let own: HashSet<&Path> = show
        .cues
        .iter()
        .chain(&show.templates)
        .filter_map(|c| c.kind.linked_media())
        .map(|m| m.file.as_path())
        .collect();
    let mut v = show.mask_paths();
    v.extend(show.template_mask_paths());
    v.retain(|f| !own.contains(f.as_path()));
    v
}

/// Of `mask_paths`, those in `gone` (the control window's check).
pub fn mask_missing_among(show: &Show, gone: &HashSet<PathBuf>) -> Vec<PathBuf> {
    mask_paths(show)
        .into_iter()
        .filter(|f| gone.contains(f))
        .collect()
}

/// The cues (and templates) using each mask file, in words, in the show's
/// order: one row per file in the Media manager.
pub fn mask_files(show: &Show) -> Vec<(PathBuf, Vec<String>)> {
    mask_paths(show)
        .into_iter()
        .map(|f| {
            let uses =
                |c: &&crate::show::Cue| c.kind.media().is_some_and(|m| m.mask.file() == Some(&f));
            let mut names: Vec<String> = show
                .cues
                .iter()
                .filter(uses)
                .map(|c| format!("{} {}", c.number, c.name).trim().to_string())
                .collect();
            names.extend(
                show.templates
                    .iter()
                    .filter(uses)
                    .map(|t| format!("the {} template", t.kind.cue_type().label())),
            );
            (f, names)
        })
        .collect()
}

/// Every alternative file the cues give for a variant choice
/// (`show::variants`), each once, in the cues' order; a file that is also
/// some cue's own or a mask file is listed (and counted) as that.
pub fn variant_paths(show: &Show) -> Vec<PathBuf> {
    let mut own: HashSet<PathBuf> = show
        .cues
        .iter()
        .chain(&show.templates)
        .filter_map(|c| c.kind.linked_media())
        .map(|m| m.file.clone())
        .collect();
    own.extend(mask_paths(show));
    let mut v = show.variant_paths();
    v.retain(|f| !own.contains(f));
    v
}

/// Of `variant_paths`, those in `gone` (the control window's check).
pub fn variant_missing_among(show: &Show, gone: &HashSet<PathBuf>) -> Vec<PathBuf> {
    variant_paths(show)
        .into_iter()
        .filter(|f| gone.contains(f))
        .collect()
}

/// The cues giving each alternative file, in words with the choice (“3
/// Welcome” (French)): one row per file in the Media manager.
pub fn variant_files(show: &Show) -> Vec<(PathBuf, Vec<String>)> {
    let listed = variant_paths(show);
    show.variant_files()
        .into_iter()
        .filter(|(f, _)| listed.contains(f))
        .collect()
}

/// Point every cue whose alternative file moved at its new place. How many
/// cues changed.
pub fn apply_variants(show: &mut Show, moved: &HashMap<PathBuf, PathBuf>) -> usize {
    let mut n = 0;
    for c in &mut show.cues {
        let Some(v) = &mut c.variants else { continue };
        let mut changed = false;
        for f in v.files.values_mut() {
            if let Some(new) = moved.get(f) {
                *f = new.clone();
                changed = true;
            }
        }
        n += usize::from(changed);
    }
    n
}

/// Point every cue and template whose mask file moved at its new place.
/// How many cues and how many templates changed.
pub fn apply_masks(show: &mut Show, moved: &HashMap<PathBuf, PathBuf>) -> (usize, usize) {
    let (mut n, mut t) = (0, 0);
    let cues = show.cues.len();
    for (i, c) in show
        .cues
        .iter_mut()
        .chain(show.templates.iter_mut())
        .enumerate()
    {
        if let Some(f) = c.kind.media_mut().and_then(|m| m.mask.file_mut())
            && let Some(new) = moved.get(f)
        {
            *f = new.clone();
            if i < cues {
                n += 1;
            } else {
                t += 1;
            }
        }
    }
    (n, t)
}

/// Point the venue at its model's new place, if it moved, and with it the
/// screens made of the venue's own objects (they name its file). Whether
/// it moved.
pub fn apply_venue(show: &mut Show, moved: &HashMap<PathBuf, PathBuf>) -> bool {
    let stage = &mut show.stage3d;
    let (old, new) = match &mut stage.venue {
        Some(v) if v.sample.is_none() => match moved.get(&v.path) {
            Some(new) => (std::mem::replace(&mut v.path, new.clone()), new.clone()),
            None => return false,
        },
        _ => return false,
    };
    for p in stage.model_paths_mut() {
        if *p == old {
            *p = new.clone();
        }
    }
    true
}

/// A model file screens are made of (not the venue's), with the files it
/// reads beside it, and the screens made of it.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenModel {
    /// The model file, then the files it reads beside it (as last listed).
    pub files: Vec<PathBuf>,
    /// The screens made of it, by name, in the show's order.
    pub screens: Vec<String>,
}

/// The model files the 3D stage's screens are made of, each once (not the
/// venue's: a screen made of one of its objects is listed with it), in
/// the screens' order.
pub fn screen_model_paths(show: &Show) -> Vec<PathBuf> {
    let venue = venue_model(show);
    let mut out: Vec<PathBuf> = Vec::new();
    for s in &show.stage3d.surfaces {
        if let crate::stage3d::SurfaceShape::Model { path, .. } = &s.shape
            && !path.as_os_str().is_empty()
            && Some(path.as_path()) != venue
            && !out.contains(path)
        {
            out.push(path.clone());
        }
    }
    out
}

/// The files each model screen's model reads beside it, as last listed (on
/// a thread: listing reads the model), one `VenueSide` per model file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScreenSides(Vec<VenueSide>);

impl ScreenSides {
    /// For the models at `models`: each as it was while it stands as it did
    /// (`old`), else listed again (reads the models: never on the main
    /// thread).
    pub fn for_models(old: ScreenSides, models: &[PathBuf]) -> ScreenSides {
        let mut old = old.0;
        ScreenSides(
            models
                .iter()
                .map(|m| {
                    let was = old
                        .iter()
                        .position(|s| s.model == *m)
                        .map(|i| old.swap_remove(i))
                        .unwrap_or_default();
                    VenueSide::for_model(was, m)
                })
                .collect(),
        )
    }

    fn of(&self, model: &Path) -> Option<&VenueSide> {
        self.0.iter().find(|s| s.model == model)
    }

    /// Every file the models read beside them, as listed.
    pub fn files(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.0.iter().flat_map(|s| s.files.iter().cloned())
    }
}

/// The model screens' files (`screen_model_paths`), each with what it reads
/// beside it (if `sides` was listed for it) and the screens made of it.
pub fn screen_models(show: &Show, sides: &ScreenSides) -> Vec<ScreenModel> {
    screen_model_paths(show)
        .into_iter()
        .map(|model| {
            let screens = show
                .stage3d
                .surfaces
                .iter()
                .filter(|s| {
                    matches!(&s.shape, crate::stage3d::SurfaceShape::Model { path, .. } if *path == model)
                })
                .map(|s| s.name.clone())
                .collect();
            let mut files = vec![model.clone()];
            if let Some(side) = sides.of(&model) {
                files.extend(side.files.iter().filter(|f| **f != model).cloned());
            }
            ScreenModel { files, screens }
        })
        .collect()
}

/// Every file of `screen_models`, each model before what it reads.
pub fn screen_files(show: &Show, sides: &ScreenSides) -> Vec<PathBuf> {
    screen_models(show, sides)
        .into_iter()
        .flat_map(|m| m.files)
        .collect()
}

/// Of `screen_files`, those in `gone` (the control window's check).
pub fn screen_missing_among(
    show: &Show,
    sides: &ScreenSides,
    gone: &HashSet<PathBuf>,
) -> Vec<PathBuf> {
    screen_files(show, sides)
        .into_iter()
        .filter(|f| gone.contains(f))
        .collect()
}

/// Point every model screen whose file moved at its new place. How many
/// screens changed.
pub fn apply_screens(show: &mut Show, moved: &HashMap<PathBuf, PathBuf>) -> usize {
    let mut n = 0;
    for p in show.stage3d.model_paths_mut() {
        if let Some(new) = moved.get(p) {
            *p = new.clone();
            n += 1;
        }
    }
    n
}

/// Point every display whose MPCDI file moved at its new place. How many
/// displays changed.
pub fn apply_mpcdi(show: &mut Show, moved: &HashMap<PathBuf, PathBuf>) -> usize {
    let mut n = 0;
    for p in show.mpcdi_paths_mut() {
        if let Some(new) = moved.get(p) {
            *p = new.clone();
            n += 1;
        }
    }
    n
}

/// Of the displays' MPCDI files (`Show::mpcdi_paths`), those in `gone`
/// (the control window's check).
pub fn mpcdi_missing_among(show: &Show, gone: &HashSet<PathBuf>) -> Vec<PathBuf> {
    show.mpcdi_paths()
        .into_iter()
        .filter(|f| gone.contains(f))
        .collect()
}

/// The displays using each MPCDI file, by name, in the show's order: one
/// row per file in the Media manager.
pub fn mpcdi_files(show: &Show) -> Vec<(PathBuf, Vec<String>)> {
    show.mpcdi_paths()
        .into_iter()
        .map(|f| {
            let names = show
                .outputs
                .iter()
                .filter(|o| o.mpcdi.as_ref().is_some_and(|m| m.path == f))
                .map(|o| o.name.clone())
                .collect();
            (f, names)
        })
        .collect()
}

/// What a relink changed (`relink`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Linked {
    pub cues: usize,
    /// The venue's model (and the screens made of its objects with it).
    pub venue: bool,
    /// Screens made of a model file of their own.
    pub screens: usize,
    /// Displays using an MPCDI file.
    pub displays: usize,
    /// Cue templates (a text template's font file).
    pub templates: usize,
    /// Cues using a mask file (`show::masks`).
    pub masks: usize,
    /// Cues giving an alternative file for a variant choice (`show::variants`).
    pub variants: usize,
}

impl Linked {
    /// In words (`linked_words`).
    pub fn words(&self) -> String {
        let mut w = words_of(self.cues, self.venue, self.screens, self.displays);
        if self.templates > 0 {
            let t = if self.templates == 1 {
                "1 cue template".to_string()
            } else {
                format!("{} cue templates", self.templates)
            };
            // "0 cues" alone says nothing moved: the templates say what did.
            w = if self.cues == 0 && !self.venue && self.screens == 0 && self.displays == 0 {
                t
            } else {
                format!("{w} and {t}")
            };
        }
        if self.masks > 0 {
            let m = if self.masks == 1 {
                "1 cue's mask file".to_string()
            } else {
                format!("{} cues' mask files", self.masks)
            };
            w = if self.cues == 0
                && !self.venue
                && self.screens == 0
                && self.displays == 0
                && self.templates == 0
            {
                m
            } else {
                format!("{w} and {m}")
            };
        }
        if self.variants > 0 {
            let v = if self.variants == 1 {
                "1 cue's alternative file".to_string()
            } else {
                format!("{} cues' alternative files", self.variants)
            };
            w = if self.cues == 0
                && !self.venue
                && self.screens == 0
                && self.displays == 0
                && self.templates == 0
                && self.masks == 0
            {
                v
            } else {
                format!("{w} and {v}")
            };
        }
        w
    }

    /// Whether one thing changed ("uses" rather than "use").
    pub fn one(&self) -> bool {
        self.cues
            + usize::from(self.venue)
            + self.screens
            + self.displays
            + self.templates
            + self.masks
            + self.variants
            == 1
    }
}

/// Point everything that used a file in `moved` at its new place: the
/// cues, the venue (and the screens made of its objects), the screens made
/// of a model file of their own.
pub fn relink(show: &mut Show, moved: &HashMap<PathBuf, PathBuf>) -> Linked {
    let moved = by_pattern(show, moved);
    let moved = &moved;
    let templates = show
        .templates
        .iter()
        .filter_map(|t| t.kind.linked_media())
        .filter(|m| moved.contains_key(&m.file))
        .count();
    let cues = apply(show, moved);
    let venue = apply_venue(show, moved);
    let screens = apply_screens(show, moved);
    let displays = apply_mpcdi(show, moved);
    let (masks, mask_templates) = apply_masks(show, moved);
    let variants = apply_variants(show, moved);
    Linked {
        cues,
        venue,
        screens,
        displays,
        templates: templates + mask_templates,
        masks,
        variants,
    }
}

/// What a relink changed, in words: "2 cues", "the venue model", "1 cue and
/// the venue model", "1 cue, the venue model and 2 screens' models".
pub fn linked_words(cues: usize, venue: bool, screens: usize) -> String {
    words_of(cues, venue, screens, 0)
}

/// `linked_words`, and "2 displays' MPCDI files".
fn words_of(cues: usize, venue: bool, screens: usize, displays: usize) -> String {
    let mut parts = Vec::new();
    if cues > 0 || (!venue && screens == 0 && displays == 0) {
        parts.push(format!("{cues} cue{}", if cues == 1 { "" } else { "s" }));
    }
    if venue {
        parts.push("the venue model".to_string());
    }
    if screens > 0 {
        parts.push(if screens == 1 {
            "1 screen's model".to_string()
        } else {
            format!("{screens} screens' models")
        });
    }
    if displays > 0 {
        parts.push(if displays == 1 {
            "1 display's MPCDI file".to_string()
        } else {
            format!("{displays} displays' MPCDI files")
        });
    }
    match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => parts.concat(),
    }
}

/// How many trailing path components two paths share (the file name counts).
fn shared_tail(a: &Path, b: &Path) -> usize {
    let parts = |p: &Path| -> Vec<OsString> {
        p.components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_os_string()),
                _ => None,
            })
            .collect()
    };
    let (a, b) = (parts(a), parts(b));
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
}

/// All the files under `root`, as paths, in a stable order, and whether it
/// stopped for lack of time (`deadline`) before it had looked everywhere. It
/// also stops, early, if `cancel` is set. A folder reached twice (a link back
/// up the tree) is read once.
fn walk(root: &Path, deadline: Instant, cancel: &AtomicBool) -> (Vec<PathBuf>, bool) {
    let mut files = Vec::new();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut timed_out = false;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !visited.insert(key) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            // `metadata` follows links, which is what a shared media drive usually is.
            match std::fs::metadata(&path) {
                Ok(m) if m.is_file() => files.push(path),
                Ok(m) if m.is_dir() && depth < MAX_DEPTH => stack.push((path, depth + 1)),
                _ => {}
            }
        }
    }
    files.sort();
    (files, timed_out)
}

/// Look for the `wanted` files by name under `root`, for at most `budget`.
/// Where a name turns up more than once, the one whose folders match the
/// original path best wins. Returns what was found, by the path it was wanted
/// at, and whether it ran out of time.
pub fn search_within(
    root: &Path,
    wanted: &[PathBuf],
    budget: Duration,
    cancel: &AtomicBool,
) -> (HashMap<PathBuf, PathBuf>, bool) {
    let (files, timed_out) = walk(root, Instant::now() + budget, cancel);
    let mut by_name: HashMap<OsString, Vec<PathBuf>> = HashMap::new();
    for f in files {
        if let Some(name) = f.file_name() {
            by_name.entry(name.to_os_string()).or_default().push(f);
        }
    }
    let mut found = HashMap::new();
    for want in wanted {
        let Some(candidates) = want.file_name().and_then(|n| by_name.get(n)) else {
            continue;
        };
        if let Some(best) = rank(want, candidates).into_iter().find(|c| c != want) {
            found.insert(want.clone(), best);
        }
    }
    (found, timed_out)
}

/// What a search of one folder came to.
#[derive(Debug, Default)]
pub struct FolderFound {
    /// The files found, by the path they were wanted at.
    pub found: HashMap<PathBuf, PathBuf>,
    /// It ran out of time before it had looked everywhere.
    pub timed_out: bool,
    /// It was stopped.
    pub stopped: bool,
}

/// `search_within` on its own thread, so a big folder (or a whole disk) can't
/// freeze the show while it is read.
pub struct FolderSearch {
    done: std::sync::mpsc::Receiver<FolderFound>,
    cancel: Arc<AtomicBool>,
    pub root: PathBuf,
    /// How many files it is looking for.
    pub wanted: usize,
}

impl FolderSearch {
    pub fn start(root: PathBuf, wanted: Vec<PathBuf>, budget: Duration) -> FolderSearch {
        let (tx, done) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (r, c, n) = (root.clone(), cancel.clone(), wanted.len());
        let _ = std::thread::Builder::new()
            .name("folder-search".into())
            .spawn(move || {
                let (found, timed_out) = search_within(&r, &wanted, budget, &c);
                let stopped = c.load(Ordering::Relaxed);
                let _ = tx.send(FolderFound {
                    found,
                    timed_out,
                    stopped,
                });
            });
        FolderSearch {
            done,
            cancel,
            root,
            wanted: n,
        }
    }

    /// The result, once there is one. (A search whose thread died without
    /// one reads as having found nothing.)
    pub fn poll(&self) -> Option<FolderFound> {
        match self.done.try_recv() {
            Ok(f) => Some(f),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(FolderFound::default()),
        }
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for FolderSearch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The files that could stand in for `want`, best first: the one whose folders
/// match the original path most, then the shallowest, then in path order.
pub fn rank(want: &Path, candidates: &[PathBuf]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = candidates.to_vec();
    v.sort();
    v.dedup();
    v.sort_by_key(|c| {
        (
            std::cmp::Reverse(shared_tail(want, c)),
            c.components().count(),
        )
    });
    v
}

// ----- Searching the whole computer ------------------------------------------

/// How long a search of the computer may run before it gives up.
pub const SEARCH_BUDGET: Duration = Duration::from_secs(90);
const SEARCH_DEPTH: usize = 16;

/// Where to look for lost media, most likely places first: beside the show,
/// the usual media folders, then the rest of the home folder and any other
/// disks that are mounted.
pub fn default_roots(show_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(d) = show_dir {
        roots.push(d.to_path_buf());
        if let Some(p) = d.parent() {
            roots.push(p.to_path_buf());
        }
    }
    if let Some(home) = home_dir() {
        for sub in [
            "Movies",
            "Videos",
            "Music",
            "Pictures",
            "Documents",
            "Desktop",
            "Downloads",
        ] {
            roots.push(home.join(sub));
        }
        roots.push(home);
    }
    // Other disks: USB and external drives, network mounts.
    for parent in ["/Volumes", "/media", "/mnt", "/run/media"] {
        if let Ok(entries) = std::fs::read_dir(parent) {
            let mut mounts: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            mounts.sort();
            roots.extend(mounts);
        }
    }
    if cfg!(windows) {
        for letter in b'D'..=b'Z' {
            roots.push(PathBuf::from(format!("{}:\\", letter as char)));
        }
    }
    let mut seen = HashSet::new();
    roots.retain(|r| r.is_dir() && seen.insert(r.clone()));
    roots
}

pub fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Folders that are never worth searching for media: hidden ones, system
/// ones, caches and application data.
fn skip_dir(name: &str, in_home: bool) -> bool {
    let n = name.to_lowercase();
    n.starts_with('.')
        || matches!(
            n.as_str(),
            "node_modules"
                | "appdata"
                | "$recycle.bin"
                | "system volume information"
                | "windows"
                | "program files"
                | "program files (x86)"
                | "programdata"
                | "proc"
                | "sys"
                | "dev"
                | "__pycache__"
        )
        // On a Mac the home folder's Library is caches and app data.
        || (in_home && n == "library")
}

/// What a running search has found so far.
#[derive(Clone, Debug, Default)]
pub struct SearchState {
    /// Files with a wanted name, by that name.
    pub hits: HashMap<OsString, Vec<PathBuf>>,
    /// Folders looked through.
    pub folders: usize,
    pub done: bool,
    /// It stopped because it ran out of time, not because it had looked everywhere.
    pub timed_out: bool,
}

/// A search of the computer for files by name, on its own thread. Results
/// come in as it goes, so suggestions can appear while it is still looking.
pub struct Search {
    state: Arc<Mutex<SearchState>>,
    cancel: Arc<AtomicBool>,
}

impl Search {
    pub fn start(roots: Vec<PathBuf>, wanted: HashSet<OsString>, budget: Duration) -> Search {
        let state = Arc::new(Mutex::new(SearchState::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (s, c) = (state.clone(), cancel.clone());
        if std::thread::Builder::new()
            .name("media-search".into())
            .spawn(move || scan(&roots, &wanted, budget, &c, &s))
            .is_err()
        {
            state.lock().done = true;
        }
        Search { state, cancel }
    }

    pub fn state(&self) -> SearchState {
        self.state.lock().clone()
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop();
    }
}

fn scan(
    roots: &[PathBuf],
    wanted: &HashSet<OsString>,
    budget: Duration,
    cancel: &AtomicBool,
    state: &Mutex<SearchState>,
) {
    let deadline = Instant::now() + budget;
    let home = home_dir();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut timed_out = false;
    'roots: for root in roots {
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                break 'roots;
            }
            if Instant::now() >= deadline {
                timed_out = true;
                break 'roots;
            }
            // A folder reached twice (a root inside another, a link back up) is read once.
            let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if !visited.insert(key) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let in_home = home.as_deref() == Some(dir.as_path());
            let mut hits: Vec<(OsString, PathBuf)> = Vec::new();
            for e in entries.flatten() {
                let name = e.file_name();
                let Ok(kind) = e.file_type() else { continue };
                // A link might be a folder or a file: look through it.
                let (is_dir, is_file) = if kind.is_symlink() {
                    std::fs::metadata(e.path())
                        .map(|m| (m.is_dir(), m.is_file()))
                        .unwrap_or((false, false))
                } else {
                    (kind.is_dir(), kind.is_file())
                };
                if is_file && wanted.contains(&name) {
                    hits.push((name, e.path()));
                } else if is_dir
                    && depth < SEARCH_DEPTH
                    && !skip_dir(&name.to_string_lossy(), in_home)
                {
                    stack.push((e.path(), depth + 1));
                }
            }
            let mut st = state.lock();
            st.folders += 1;
            for (name, path) in hits {
                st.hits.entry(name).or_default().push(path);
            }
        }
    }
    let mut st = state.lock();
    st.done = true;
    st.timed_out = timed_out;
}

/// For each wanted path, the files found that could replace it, best first.
pub fn suggestions(
    hits: &HashMap<OsString, Vec<PathBuf>>,
    wanted: &[PathBuf],
) -> HashMap<PathBuf, Vec<PathBuf>> {
    wanted
        .iter()
        .filter_map(|want| {
            let found = hits.get(want.file_name()?)?;
            // (A sequence's first frame is there when another frame is
            // missing: it is no suggestion for itself.)
            let ranked: Vec<PathBuf> = rank(want, found)
                .into_iter()
                .filter(|c| c != want)
                .collect();
            (!ranked.is_empty()).then(|| (want.clone(), ranked))
        })
        .collect()
}

/// `moved` as found by name (a sequence by its first frame: `sought`) made
/// what `apply` takes: a sequence by its pattern. A first frame is left in
/// only for a cue whose own file it is and which is missing (one stat).
pub fn by_pattern(show: &Show, moved: &HashMap<PathBuf, PathBuf>) -> HashMap<PathBuf, PathBuf> {
    let mut out = moved.clone();
    let mut firsts: HashSet<PathBuf> = HashSet::new();
    for m in show.cues.iter().filter_map(|c| c.kind.linked_media()) {
        if m.sequence_here().is_none() {
            continue;
        }
        let first = sought(m);
        if let Some(new) = moved.get(&first) {
            out.entry(m.file.clone()).or_insert_with(|| new.clone());
            firsts.insert(first);
        }
    }
    for f in firsts {
        let a_files_own = show
            .cues
            .iter()
            .filter_map(|c| c.kind.linked_media())
            .any(|m| m.sequence_here().is_none() && m.file == f);
        if !(a_files_own && !f.is_file()) {
            out.remove(&f);
        }
    }
    out
}

/// Point every cue that used a file at its new place. Returns how many cues changed.
///
/// An image sequence is moved by its first frame (`handle`): its frames are
/// found again from the new one (its folder is read once: `sequence::
/// detect`), any frame of it will do, and the run found is the sequence's
/// from now on (its rate is kept). If the new file is no frame of a
/// sequence, the pattern moves to its folder as it was.
pub fn apply(show: &mut Show, moved: &HashMap<PathBuf, PathBuf>) -> usize {
    apply_found(show, moved, &HashMap::new())
}

/// `apply`, with what was found beside a new frame (a dialog's thread read
/// its folder: `sequence_ui::look_beside`). Without it no folder is read
/// here: the sequence moves to the new frame's folder under the pattern its
/// name has, with its frames as they were.
pub fn apply_found(
    show: &mut Show,
    moved: &HashMap<PathBuf, PathBuf>,
    found: &HashMap<PathBuf, sequence::Found>,
) -> usize {
    let mut n = 0;
    // The templates' files move with the cues' (a text template's font),
    // though only the cues are counted.
    let cues = show.cues.len();
    for (i, cue) in show.cues.iter_mut().chain(&mut show.templates).enumerate() {
        let Some(m) = cue.kind.media_mut() else {
            continue;
        };
        let Some(new) = moved.get(&m.file) else {
            continue;
        };
        let counted = usize::from(i < cues);
        let readable = m.sequence_here().is_some();
        match &mut m.sequence {
            Some(seq) if readable => {
                match found.get(new) {
                    // The run found holds the sequence's (or more), or is
                    // another sequence altogether: it is the sequence now.
                    // One that holds only part of it (a frame missing there
                    // too) moves the pattern and keeps the frames, so the
                    // missing frames stay said; *Use them* on the cue's page
                    // takes the shorter run on purpose.
                    Some(f) => {
                        let (a, n) = (seq.start, seq.count);
                        let holds = f.start <= a
                            && u64::from(f.start) + u64::from(f.count)
                                >= u64::from(a) + u64::from(n);
                        let apart = u64::from(f.start) + u64::from(f.count) <= u64::from(a)
                            || u64::from(a) + u64::from(n) <= u64::from(f.start);
                        m.file = f.file.clone();
                        if holds || apart {
                            seq.start = f.start;
                            seq.count = f.count;
                        }
                    }
                    None => {
                        let name = new.file_name().map(|n| n.to_string_lossy().into_owned());
                        let same = sequence::pattern_of(&m.file)
                            .zip(name.as_deref())
                            .is_some_and(|(p, n)| p.number_of(n).is_some());
                        let pattern = if same {
                            sequence::pattern_of(&m.file)
                        } else {
                            name.as_deref().and_then(sequence::pattern_of_name)
                        };
                        if let Some(p) = pattern {
                            m.file = new.with_file_name(p.name());
                        }
                    }
                }
            }
            _ => m.file = new.clone(),
        }
        n += counted;
    }
    n
}

/// The files *Copy all media into a folder* copies one by one: each cue's
/// and template's file (a text's font), and the displays' MPCDI files, each
/// once. Image sequences are copied whole, apart (`collect_sequences`).
pub fn collect_files(show: &Show) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = show
        .cues
        .iter()
        .chain(&show.templates)
        .filter_map(|c| c.kind.linked_media())
        .filter(|m| m.sequence_here().is_none())
        .map(|m| m.file.clone())
        .filter(|f| !f.as_os_str().is_empty())
        .collect();
    files.extend(show.mpcdi_paths());
    files.extend(mask_paths(show));
    files.extend(variant_paths(show));
    files.sort();
    files.dedup();
    files
}

/// Copy image sequences into folders of their own in `dest` (each frame
/// under its own name: a renamed frame would break the numbering), and add
/// to `out` where each sequence's first frame went (`moved`, which `apply`
/// takes). A sequence's folder is named after its frames (`shot_` -> `shot`);
/// a folder of that name holding other files gets `shot_2` and so on.
pub fn collect_sequences(
    out: &mut Collected,
    dest: &Path,
    seqs: &[(PathBuf, crate::show::ImageSequence)],
    progress: &Arc<AtomicUsize>,
) {
    let mut used: HashSet<PathBuf> = HashSet::new();
    for (file, seq) in seqs {
        let frames = sequence::frame_paths(file, seq);
        let Some(first) = frames.first() else {
            continue;
        };
        let Some(pattern) = sequence::pattern_of(file) else {
            continue;
        };
        let base = {
            let b = pattern
                .prefix
                .trim_end_matches(|c: char| !c.is_alphanumeric())
                .to_string();
            if b.is_empty() {
                "sequence".to_string()
            } else {
                b
            }
        };
        let first_name = first.file_name().map(PathBuf::from).unwrap_or_default();
        // Whose copy a folder holds: the source pattern, in a note in it.
        let whose = file.to_string_lossy().into_owned();
        let mut k = 1;
        let folder = loop {
            let f = if k == 1 {
                dest.join(&base)
            } else {
                dest.join(format!("{base}_{k}"))
            };
            // The sequence itself (copying a folder onto itself), its own
            // copy made before (the note says so), or a folder no other
            // sequence took that is empty or not there yet. Frames of the
            // same length are no sign: uncompressed frames all have it.
            let own = same_file(&f.join(&first_name), first)
                || std::fs::read_to_string(f.join(COPY_NOTE)).is_ok_and(|w| w == whose);
            let free = !f.exists() || std::fs::read_dir(&f).is_ok_and(|mut d| d.next().is_none());
            if !used.contains(&f) && (own || free) {
                break f;
            }
            k += 1;
        };
        used.insert(folder.clone());
        if let Err(e) = std::fs::create_dir_all(&folder) {
            out.failed.push((first.clone(), e.to_string()));
            progress.fetch_add(frames.len(), Ordering::Relaxed);
            continue;
        }
        if !same_file(&folder.join(&first_name), first) {
            let _ = std::fs::write(folder.join(COPY_NOTE), &whose);
        }
        let mut whole = true;
        for f in &frames {
            let target = folder.join(f.file_name().unwrap_or_default());
            if !f.is_file() {
                out.failed.push((f.clone(), "the file is missing".into()));
                whole = false;
            } else if same_file(f, &target) || same_bytes(f, &target) {
                // (A frame rendered again since, of the same length, differs
                // in its bytes: copied again.)
                out.already_there += 1;
            } else {
                match std::fs::copy(f, &target) {
                    Ok(_) => out.copied += 1,
                    Err(e) => {
                        out.failed.push((f.clone(), e.to_string()));
                        whole = false;
                    }
                }
            }
            progress.fetch_add(1, Ordering::Relaxed);
        }
        if whole && !same_file(first, &folder.join(&first_name)) {
            out.moved.insert(first.clone(), folder.join(&first_name));
        }
    }
}

/// The note in a sequence's folder made by *Copy all media into a folder…*:
/// which sequence it is a copy of.
const COPY_NOTE: &str = ".newq-sequence";

/// Whether two files are there with the same bytes (a copy made before).
fn same_bytes(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if !x.is_file() || !y.is_file() || x.len() != y.len() {
        return false;
    }
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else {
        return false;
    };
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let n = match fa.read(&mut ba) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if n == 0 {
            return true;
        }
        if fb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

/// What copying a show's media together did.
#[derive(Debug, Default, PartialEq)]
pub struct Collected {
    /// Old path → where the file is now (in the folder).
    pub moved: HashMap<PathBuf, PathBuf>,
    pub copied: usize,
    /// Files that were already in the folder.
    pub already_there: usize,
    /// Files that were missing, or couldn't be copied, with the reason.
    pub failed: Vec<(PathBuf, String)>,
}

/// Whether two paths are the same file on disk.
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Where each file goes in `dest`: its own name, or `name_2.ext`, `name_3.ext`…
/// when another file has taken it. The same source always gets the same place.
pub fn plan_collect(dest: &Path, files: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    let mut taken: HashMap<PathBuf, PathBuf> = HashMap::new(); // target → source
    let mut plan: Vec<(PathBuf, PathBuf)> = Vec::new();
    for src in files {
        if plan.iter().any(|(s, _)| s == src) {
            continue;
        }
        let name = src.file_name().map(PathBuf::from).unwrap_or_default();
        let stem = name
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = name
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let mut n = 1;
        let target = loop {
            let candidate = if n == 1 {
                dest.join(&name)
            } else {
                dest.join(format!("{stem}_{n}{ext}"))
            };
            match taken.get(&candidate) {
                // A file that is already in the folder keeps its place.
                None if !candidate.exists() || same_file(&candidate, src) => break candidate,
                // Something else is there already: leave it alone.
                None => n += 1,
                Some(owner) if owner == src => break candidate,
                Some(_) => n += 1,
            }
        };
        taken.insert(target.clone(), src.clone());
        plan.push((src.clone(), target));
    }
    plan
}

/// Copy the media of the cues in `files` into `dest` (made if needed).
/// `progress` counts files done, for a progress bar.
pub fn collect(dest: &Path, files: &[PathBuf], progress: &Arc<AtomicUsize>) -> Collected {
    let mut out = Collected::default();
    if let Err(e) = std::fs::create_dir_all(dest) {
        out.failed
            .extend(files.iter().map(|f| (f.clone(), format!("{e}"))));
        return out;
    }
    let dest_real = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    let mut unique: Vec<PathBuf> = Vec::new();
    for f in files {
        if !unique.contains(f) {
            unique.push(f.clone());
        }
    }
    // A file already in the folder stays where it is; the others are placed around it.
    let (inside, outside): (Vec<_>, Vec<_>) = unique.iter().cloned().partition(|f| {
        std::fs::canonicalize(f).is_ok_and(|c| c.parent() == Some(dest_real.as_path()))
    });
    for _ in &inside {
        out.already_there += 1;
        progress.fetch_add(1, Ordering::Relaxed);
    }
    let mut all = inside.clone();
    all.extend(outside.iter().cloned());
    for (src, target) in plan_collect(dest, &all) {
        if inside.contains(&src) {
            continue;
        }
        if !src.is_file() {
            out.failed.push((src, "the file is missing".into()));
        } else if same_file(&src, &target) {
            // The folder's own name for it is a link to the file itself:
            // copying onto it would open the file for writing and empty it.
            out.already_there += 1;
        } else {
            match std::fs::copy(&src, &target) {
                Ok(_) => {
                    out.copied += 1;
                    out.moved.insert(src, target);
                }
                Err(e) => out.failed.push((src, e.to_string())),
            }
        }
        progress.fetch_add(1, Ordering::Relaxed);
    }
    out
}

/// `collect`, and the models (the venue's, the model screens'), each with
/// the files it reads beside it: a model is placed as a cue's file is (and
/// is in `moved`), the files beside it go where the copy of the model will
/// look for them, in their own folders under it, never renamed.
pub fn collect_with_models(
    dest: &Path,
    files: &[PathBuf],
    models: &[(PathBuf, Vec<PathBuf>)],
    progress: &Arc<AtomicUsize>,
) -> Collected {
    let mut all = files.to_vec();
    all.extend(models.iter().map(|(m, _)| m.clone()));
    let mut out = collect(dest, &all, progress);
    for (model, side) in models {
        beside_the_copy(&mut out, model, side, progress);
    }
    out
}

/// The files `side` that `model` reads beside it, put where the copy of
/// the model (as `collect` placed it: `out.moved`) will look for them.
fn beside_the_copy(
    out: &mut Collected,
    model: &Path,
    side: &[PathBuf],
    progress: &Arc<AtomicUsize>,
) {
    // Where the model is now: its copy, or where it was (already in the
    // folder, or missing: then its files can't be placed either).
    let new_model = out.moved.get(model).cloned().unwrap_or(model.to_path_buf());
    let (Some(from), Some(to)) = (model.parent(), new_model.parent()) else {
        return;
    };
    for f in side {
        let target = f.strip_prefix(from).ok().map(|rel| to.join(rel));
        match target {
            _ if !f.is_file() => out.failed.push((f.clone(), "the file is missing".into())),
            None => out
                .failed
                .push((f.clone(), "it isn't in its model's folder".into())),
            Some(t) if t == *f || same_file(&t, f) => out.already_there += 1,
            Some(t) if t.exists() => out.failed.push((
                f.clone(),
                format!("a different file is already at {}", t.display()),
            )),
            Some(t) => {
                let made = t
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::copy(f, &t));
                match made {
                    Ok(_) => out.copied += 1,
                    Err(e) => out.failed.push((f.clone(), e.to_string())),
                }
            }
        }
        progress.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show::{CueKind, CueType};

    /// A show whose venue is an OBJ with materials and a texture in a
    /// subfolder beside it.
    fn venue_show(d: &Path) -> (Show, PathBuf) {
        let model = d.join("venue/room.obj");
        touch(
            &model,
            "mtllib room.mtl\nusemtl m\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        );
        touch(&d.join("venue/room.mtl"), "newmtl m\nmap_Kd tex/wood.png\n");
        touch(&d.join("venue/tex/wood.png"), "not really a picture");
        let mut show = show_with(&[d.join("clip.mp4")]);
        show.stage3d.venue = Some(crate::stage3d::Venue::new(model.clone()));
        (show, model)
    }

    #[test]
    fn the_venue_model_is_listed_found_and_relinked_like_a_cues_file() {
        let d = dir("venue");
        let (mut show, model) = venue_show(&d.join("old"));
        let side = VenueSide::for_model(VenueSide::default(), &model);
        assert_eq!(
            side.files,
            vec![
                d.join("old/venue/room.mtl"),
                d.join("old/venue/tex/wood.png")
            ]
        );
        // Listed again only when the model changes.
        assert_eq!(VenueSide::for_model(side.clone(), &model), side);
        let all = venue_files(&show, &side);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0], model);
        assert_eq!(missing_files(&show), vec![d.join("old/clip.mp4")]);
        // A missing texture is listed (it is one of the show's files), but
        // isn't something to look for: the model names it.
        std::fs::remove_file(d.join("old/venue/tex/wood.png")).unwrap();
        let gone: HashSet<PathBuf> = all.iter().filter(|f| !f.is_file()).cloned().collect();
        assert_eq!(
            venue_missing_among(&show, &side, &gone),
            vec![d.join("old/venue/tex/wood.png")]
        );
        assert_eq!(missing_files(&show).len(), 1);
        // The show moved: the model is missing and found again by name.
        std::fs::rename(d.join("old"), d.join("new")).unwrap();
        assert_eq!(
            missing_files(&show),
            vec![d.join("old/clip.mp4"), model.clone()]
        );
        let found = search_all(&d.join("new"), &missing_files(&show));
        assert_eq!(found[&model], d.join("new/venue/room.obj"));
        assert_eq!(apply(&mut show, &found), 0, "no cue's file is there");
        assert!(apply_venue(&mut show, &found));
        assert_eq!(
            show.stage3d.venue.as_ref().unwrap().path,
            d.join("new/venue/room.obj")
        );
        assert!(missing_files(&show).iter().all(|f| f.ends_with("clip.mp4")));
        assert_eq!(linked_words(0, true, 0), "the venue model");
        assert_eq!(linked_words(1, true, 0), "1 cue and the venue model");
        assert_eq!(linked_words(2, false, 0), "2 cues");
        assert_eq!(linked_words(0, false, 0), "0 cues");
        assert_eq!(linked_words(0, false, 1), "1 screen's model");
        assert_eq!(
            linked_words(1, true, 2),
            "1 cue, the venue model and 2 screens' models"
        );
        // Saved, its path is kept beside the show's, as a cue's is.
        let saved = d.join("new/show.newq");
        show.save(&saved).unwrap();
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
        let written = raw["stage3d"]["venue"]["path"].as_str().unwrap();
        assert!(Path::new(written).is_relative(), "{written}");
        let back = Show::load(&saved).unwrap();
        assert_eq!(
            back.stage3d.venue.unwrap().path,
            d.join("new/venue/room.obj")
        );
        // A sample venue is never a file to find.
        show.stage3d.venue.as_mut().unwrap().sample =
            Some(crate::stage3d::samples::SampleVenue::Arena);
        show.stage3d.venue.as_mut().unwrap().path = PathBuf::from("/gone/room.obj");
        assert!(venue_model(&show).is_none());
        assert!(venue_files(&show, &side).is_empty());
        assert!(missing_files(&show).iter().all(|f| f.ends_with("clip.mp4")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn copying_the_media_together_takes_the_venue_and_its_files_along() {
        let d = dir("venue_collect");
        let (mut show, model) = venue_show(&d.join("src"));
        touch(&d.join("src/clip.mp4"), "x");
        // A cue's file of the same name as the model's texture, elsewhere.
        touch(&d.join("src/other/wood.png"), "another picture");
        let c = show.make_cue(CueType::Image, Some(d.join("src/other/wood.png")), 0);
        show.cues.push(c);
        let side = VenueSide::for_model(VenueSide::default(), &model);
        let files: Vec<PathBuf> = show
            .cues
            .iter()
            .filter_map(|c| c.kind.file_media())
            .map(|m| m.file.clone())
            .filter(|f| !f.as_os_str().is_empty())
            .collect();
        let dest = d.join("together");
        let progress = Arc::new(AtomicUsize::new(0));
        let got = collect_with_models(
            &dest,
            &files,
            &[(model.clone(), side.files.clone())],
            &progress,
        );
        assert!(got.failed.is_empty(), "{:?}", got.failed);
        assert_eq!(got.copied, 5);
        assert_eq!(progress.load(Ordering::Relaxed), 5);
        assert_eq!(got.moved[&model], dest.join("room.obj"));
        assert_eq!(
            std::fs::read_to_string(dest.join("tex/wood.png")).unwrap(),
            "not really a picture",
            "in its own folder, beside the model"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("wood.png")).unwrap(),
            "another picture"
        );
        apply(&mut show, &got.moved);
        assert!(apply_venue(&mut show, &got.moved));
        // The copy reads: the model finds its materials and texture.
        let copied = dest.join("room.obj");
        assert_eq!(
            crate::stage3d::load::venue_files(&copied),
            vec![dest.join("room.mtl"), dest.join("tex/wood.png")]
        );
        let venue = show.stage3d.venue.clone().unwrap();
        let loaded = crate::stage3d::load::load_venue(&copied, &venue);
        assert!(loaded.is_ok(), "{:?}", loaded.err());
        // Again into the same folder: everything is already there.
        let side = VenueSide::for_model(VenueSide::default(), &copied);
        let files: Vec<PathBuf> = show
            .cues
            .iter()
            .filter_map(|c| c.kind.file_media())
            .map(|m| m.file.clone())
            .filter(|f| !f.as_os_str().is_empty())
            .collect();
        let again = collect_with_models(&dest, &files, &[(copied.clone(), side.files)], &progress);
        assert!(again.failed.is_empty(), "{:?}", again.failed);
        assert_eq!(again.copied, 0);
        assert_eq!(again.already_there, 5);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A model screen whose file is `path` (None: the whole file), named.
    fn model_screen(show: &mut Show, path: &Path, object: Option<&str>, name: &str) {
        use crate::stage3d::{LengthUnit, SurfaceShape, UpAxis};
        let id = show.add_surface(Some(SurfaceShape::Model {
            path: path.to_path_buf(),
            object: object.map(String::from),
            units: LengthUnit::Metres,
            up: UpAxis::Y,
            bounds: [[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            triangles: 1,
        }));
        show.stage3d.surface_mut(id).unwrap().name = name.into();
    }

    /// `venue_show`'s venue with a screen made of one of its objects, and
    /// two screens made of a model file of their own (`screens/panel.obj`,
    /// with its materials and a picture in a folder beside it).
    fn screens_show(d: &Path) -> (Show, PathBuf, PathBuf) {
        let (mut show, venue) = venue_show(d);
        let panel = d.join("screens/panel.obj");
        touch(
            &panel,
            "mtllib panel.mtl\nusemtl p\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        );
        touch(
            &d.join("screens/panel.mtl"),
            "newmtl p\nmap_Kd maps/p.png\n",
        );
        touch(&d.join("screens/maps/p.png"), "the panel's picture");
        model_screen(&mut show, &venue, Some("Wall"), "Wall");
        model_screen(&mut show, &panel, None, "Panel L");
        model_screen(&mut show, &panel, None, "Panel R");
        (show, venue, panel)
    }

    /// The model screens' files are the show's files: each model once with
    /// what it reads beside it (the venue's file, which a screen made of its
    /// object names, with the venue), missing ones found again by name and
    /// relinked; the venue relinked takes the screens made of its objects
    /// with it, so their objects stay out of the venue.
    #[test]
    fn model_screens_files_are_listed_found_and_relinked_with_the_venue() {
        let d = dir("screens");
        let (mut show, venue, panel) = screens_show(&d.join("old"));
        assert_eq!(screen_model_paths(&show), vec![panel.clone()]);
        let sides = ScreenSides::for_models(ScreenSides::default(), &screen_model_paths(&show));
        // Listed again only when a model changes.
        assert_eq!(
            ScreenSides::for_models(sides.clone(), &screen_model_paths(&show)),
            sides
        );
        let models = screen_models(&show, &sides);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].screens, vec!["Panel L", "Panel R"]);
        assert_eq!(
            models[0].files,
            vec![
                panel.clone(),
                d.join("old/screens/panel.mtl"),
                d.join("old/screens/maps/p.png")
            ]
        );
        assert_eq!(screen_files(&show, &sides), models[0].files);
        assert_eq!(missing_files(&show), vec![d.join("old/clip.mp4")]);
        // A missing picture of the model: one of the show's files, but not
        // one to look for.
        std::fs::remove_file(d.join("old/screens/maps/p.png")).unwrap();
        let gone: HashSet<PathBuf> = screen_files(&show, &sides)
            .into_iter()
            .filter(|f| !f.is_file())
            .collect();
        assert_eq!(
            screen_missing_among(&show, &sides, &gone),
            vec![d.join("old/screens/maps/p.png")]
        );
        assert_eq!(missing_files(&show).len(), 1);
        touch(&d.join("old/screens/maps/p.png"), "the panel's picture");
        // The show moved: the venue and the panel are missing, once each
        // (sorted), and found again by name.
        std::fs::rename(d.join("old"), d.join("new")).unwrap();
        let wanted = missing_files(&show);
        assert_eq!(
            wanted,
            vec![d.join("old/clip.mp4"), panel.clone(), venue.clone()]
        );
        let found = search_all(&d.join("new"), &wanted);
        let linked = relink(&mut show, &found);
        assert_eq!(
            linked,
            Linked {
                cues: 0,
                venue: true,
                screens: 2,
                displays: 0,
                templates: 0,
                masks: 0,
                variants: 0,
            }
        );
        assert_eq!(linked.words(), "the venue model and 2 screens' models");
        assert!(!linked.one());
        let paths: Vec<PathBuf> = show.stage3d.model_paths_mut().map(|p| p.clone()).collect();
        assert_eq!(
            paths,
            vec![
                d.join("new/venue/room.obj"),
                d.join("new/screens/panel.obj"),
                d.join("new/screens/panel.obj")
            ],
            "the screen made of the venue's object followed the venue"
        );
        assert!(
            show.stage3d.venue_objects_taken().contains("Wall"),
            "its object stays out of the venue"
        );
        assert!(missing_files(&show).iter().all(|f| f.ends_with("clip.mp4")));
        // The venue alone relinked (Locate… on its row): its object's screen
        // follows it, the others stay.
        let moved = HashMap::from([(d.join("new/venue/room.obj"), d.join("x/room.obj"))]);
        assert!(apply_venue(&mut show, &moved));
        let paths: Vec<PathBuf> = show.stage3d.model_paths_mut().map(|p| p.clone()).collect();
        assert_eq!(paths[0], d.join("x/room.obj"));
        assert_eq!(paths[1], d.join("new/screens/panel.obj"));
        assert!(show.stage3d.venue_objects_taken().contains("Wall"));
        // A screen's model relinked by itself.
        let moved = HashMap::from([(d.join("new/screens/panel.obj"), d.join("y/panel.obj"))]);
        assert_eq!(relink(&mut show, &moved).words(), "2 screens' models");
        // With a sample venue, a screen once made of the venue's file is a
        // model file of its own to find.
        show.stage3d.venue.as_mut().unwrap().sample =
            Some(crate::stage3d::samples::SampleVenue::Arena);
        assert_eq!(
            screen_model_paths(&show),
            vec![d.join("x/room.obj"), d.join("y/panel.obj")]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Copying the media together takes the model screens' files along, each
    /// with what it reads beside it, and points the screens at the copies.
    #[test]
    fn copying_the_media_together_takes_the_model_screens_files_along() {
        let d = dir("screens_collect");
        let (mut show, venue, panel) = screens_show(&d.join("src"));
        touch(&d.join("src/clip.mp4"), "x");
        let venue_side = VenueSide::for_model(VenueSide::default(), &venue);
        let sides = ScreenSides::for_models(ScreenSides::default(), &screen_model_paths(&show));
        let models: Vec<(PathBuf, Vec<PathBuf>)> =
            std::iter::once((venue.clone(), venue_side.files))
                .chain(
                    screen_models(&show, &sides)
                        .into_iter()
                        .map(|m| (m.files[0].clone(), m.files[1..].to_vec())),
                )
                .collect();
        let dest = d.join("together");
        let progress = Arc::new(AtomicUsize::new(0));
        let got = collect_with_models(&dest, &[d.join("src/clip.mp4")], &models, &progress);
        assert!(got.failed.is_empty(), "{:?}", got.failed);
        // The clip, the venue and its two, the panel and its two.
        assert_eq!(got.copied, 7);
        assert_eq!(progress.load(Ordering::Relaxed), 7);
        assert_eq!(got.moved[&panel], dest.join("panel.obj"));
        assert_eq!(
            std::fs::read_to_string(dest.join("maps/p.png")).unwrap(),
            "the panel's picture",
            "in its own folder, beside the model"
        );
        let linked = relink(&mut show, &got.moved);
        assert_eq!(
            linked.words(),
            "1 cue, the venue model and 2 screens' models"
        );
        let paths: Vec<PathBuf> = show.stage3d.model_paths_mut().map(|p| p.clone()).collect();
        assert_eq!(
            paths,
            vec![
                dest.join("room.obj"),
                dest.join("panel.obj"),
                dest.join("panel.obj")
            ]
        );
        // The copy reads, with its materials and picture.
        assert_eq!(
            crate::stage3d::load::venue_files(&dest.join("panel.obj")),
            vec![dest.join("panel.mtl"), dest.join("maps/p.png")]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn collecting_never_copies_a_file_onto_itself_through_a_link() {
        let root = dir("selfcopy");
        let media = root.join("media");
        let dest = root.join("collected");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let clip = media.join("clip.mp4");
        std::fs::write(&clip, b"precious media").unwrap();
        // The folder already has a link to the original under the name it would get.
        std::os::unix::fs::symlink(&clip, dest.join("clip.mp4")).unwrap();
        let progress = Arc::new(AtomicUsize::new(0));
        let got = collect(&dest, std::slice::from_ref(&clip), &progress);
        assert_eq!(std::fs::read(&clip).unwrap(), b"precious media");
        assert!(got.failed.is_empty(), "{:?}", got.failed);
        assert_eq!(got.copied, 0);
        assert_eq!(got.already_there, 1);
        assert_eq!(progress.load(Ordering::Relaxed), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A text cue's font file is the show's media: found missing, found
    /// again by a folder search, and collected with the rest, its cue
    /// following it each time (and drawn from where it is now).
    /// A text template's font file is the show's media as a cue's is:
    /// collected, found again when missing, and kept beside the show.
    #[test]
    fn a_text_templates_font_file_is_collected_relinked_and_saved_beside_the_show() {
        let root = dir("template_font");
        let fonts = root.join("fonts");
        std::fs::create_dir_all(&fonts).unwrap();
        let file = crate::fonts::tests::hack_file(&fonts);
        let mut show = Show::default();
        let mut cue = show.make_cue(crate::show::CueType::Text, None, 0);
        if let crate::show::CueKind::Text(t) = &mut cue.kind {
            t.media.file = file.clone();
        }
        show.set_template(&cue);
        let font_of = |show: &Show| show.templates[0].kind.media().unwrap().file.clone();
        assert_eq!(font_of(&show), file, "a template keeps its font");
        // Counted once: as the cue's while a cue uses it too.
        assert_eq!(template_files(&show), vec![file.clone()]);
        let mut with_cue = show.clone();
        with_cue.cues.push(cue.clone());
        assert!(template_files(&with_cue).is_empty());
        assert_eq!(collect_files(&with_cue), vec![file.clone()]);
        // Collected (no cue uses it).
        assert_eq!(collect_files(&show), vec![file.clone()]);
        let dest = root.join("show");
        let progress = Arc::new(AtomicUsize::new(0));
        let got = collect(&dest, &collect_files(&show), &progress);
        assert!(got.failed.is_empty(), "{:?}", got.failed);
        let mut copy = show.clone();
        let linked = relink(&mut copy, &got.moved);
        assert_eq!(linked.words(), "1 cue template", "said, not \"0 cues\"");
        assert!(linked.one());
        let both = Linked {
            cues: 2,
            templates: 2,
            ..Linked::default()
        };
        assert_eq!(both.words(), "2 cues and 2 cue templates");
        assert_eq!(apply(&mut show, &got.moved), 0, "no cue was moved");
        let moved = font_of(&show);
        assert!(moved.starts_with(&dest), "{}", moved.display());
        // Saved beside the show: written relative, read back where it is.
        let path = dest.join("a.newq");
        show.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&dest.display().to_string()), "relative");
        assert_eq!(font_of(&Show::load(&path).unwrap()), moved);
        // Missing, then found by a search.
        let gone = root.join("gone").join("Hack-Regular.ttf");
        show.templates[0].kind.media_mut().unwrap().file = gone.clone();
        assert_eq!(missing_files(&show), vec![gone.clone()]);
        let found = search_all(&fonts, &missing_files(&show));
        apply(&mut show, &found);
        assert_eq!(font_of(&show), file);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_text_cues_font_file_is_relinked_and_collected() {
        let root = dir("font");
        let fonts = root.join("fonts");
        std::fs::create_dir_all(&fonts).unwrap();
        let file = crate::fonts::tests::hack_file(&fonts);
        let mut show = Show::default();
        let mut cue = show.make_cue(crate::show::CueType::Text, None, 0);
        let id = cue.id;
        let gone = root.join("was here").join("Hack-Regular.ttf");
        if let crate::show::CueKind::Text(t) = &mut cue.kind {
            t.media.file = gone.clone();
        }
        show.cues.push(cue);
        let font_of = |show: &Show| show.cue(id).unwrap().kind.media().unwrap().file.clone();
        // Missing, then found by a search of the folder.
        assert_eq!(missing(&show), vec![(id, gone.clone())]);
        let found = search_all(&root, &missing_files(&show));
        assert_eq!(found.get(&gone), Some(&file));
        assert_eq!(apply(&mut show, &found), 1);
        assert_eq!(font_of(&show), file);
        assert!(missing(&show).is_empty());
        // Collected into a folder with the rest.
        let dest = root.join("collected");
        let progress = Arc::new(AtomicUsize::new(0));
        let files = crate::net::store::manifest::media_paths(&show);
        assert_eq!(files, vec![file.clone()]);
        let got = collect(&dest, &files, &progress);
        assert!(got.failed.is_empty(), "{:?}", got.failed);
        assert_eq!(got.copied, 1);
        assert_eq!(apply(&mut show, &got.moved), 1);
        let now = font_of(&show);
        assert!(now.starts_with(&dest), "{}", now.display());
        let crate::show::CueKind::Text(t) = &show.cue(id).unwrap().kind else {
            panic!()
        };
        let a = crate::text::render_with(t, (320, 180), Some(&now));
        let b = crate::text::render_with(t, (320, 180), Some(&file));
        assert!(a.data == b.data);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("newq_relink_{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// `search_within`, with all the time it wants.
    fn search_all(root: &Path, wanted: &[PathBuf]) -> HashMap<PathBuf, PathBuf> {
        search_within(
            root,
            wanted,
            Duration::from_secs(60),
            &AtomicBool::new(false),
        )
        .0
    }

    fn touch(p: &Path, content: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn show_with(files: &[PathBuf]) -> Show {
        let mut show = Show::default();
        for f in files {
            let c = show.make_cue(CueType::Video, Some(f.clone()), show.cues.len());
            show.cues.push(c);
        }
        let n = show.make_cue(CueType::Wait, None, show.cues.len());
        show.cues.push(n);
        show
    }

    fn file_of(show: &Show, i: usize) -> PathBuf {
        show.cues[i].kind.file_media().unwrap().file.clone()
    }

    #[test]
    fn lists_the_cues_whose_files_are_gone() {
        let d = dir("missing");
        touch(&d.join("here.mp4"), "x");
        let show = show_with(&[d.join("here.mp4"), d.join("gone.mp4")]);
        let m = missing(&show);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, show.cues[1].id);
        assert_eq!(m[0].1, d.join("gone.mp4"));
        // A cue with no file yet isn't "missing"; it just isn't set up.
        let mut show = show;
        let blank = show.make_cue(CueType::Video, None, 0);
        show.cues.push(blank);
        assert_eq!(missing(&show).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn finds_files_by_name_in_a_new_place() {
        let d = dir("search");
        touch(&d.join("new/media/act1/intro.mp4"), "x");
        touch(&d.join("new/media/act2/outro.mp4"), "x");
        touch(&d.join("new/media/tone.wav"), "x");
        let wanted = vec![
            PathBuf::from("/old/show/act1/intro.mp4"),
            PathBuf::from("/old/show/act2/outro.mp4"),
            PathBuf::from("/old/tone.wav"),
            PathBuf::from("/old/nowhere.mp4"),
        ];
        let found = search_all(&d.join("new"), &wanted);
        assert_eq!(found.len(), 3);
        assert_eq!(found[&wanted[0]], d.join("new/media/act1/intro.mp4"));
        assert_eq!(found[&wanted[1]], d.join("new/media/act2/outro.mp4"));
        assert_eq!(found[&wanted[2]], d.join("new/media/tone.wav"));
        assert!(!found.contains_key(&wanted[3]), "not found stays not found");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_search_stops_at_its_time_limit_and_when_told() {
        let d = dir("budget");
        touch(&d.join("a/b/clip.mp4"), "x");
        let want = vec![PathBuf::from("/old/clip.mp4")];
        // No time at all: it gives up at once and says so.
        let (found, timed_out) = search_within(&d, &want, Duration::ZERO, &AtomicBool::new(false));
        assert!(timed_out && found.is_empty());
        // Told to stop: it stops, and that isn't running out of time.
        let stop = AtomicBool::new(true);
        let (found, timed_out) = search_within(&d, &want, Duration::from_secs(60), &stop);
        assert!(!timed_out && found.is_empty());
        // With time and no stop it finds the file.
        let (found, timed_out) =
            search_within(&d, &want, Duration::from_secs(60), &AtomicBool::new(false));
        assert!(!timed_out);
        assert_eq!(found[&want[0]], d.join("a/b/clip.mp4"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_back_up_the_tree_is_not_followed_round_and_round() {
        let d = dir("loop");
        touch(&d.join("a/clip.mp4"), "x");
        std::os::unix::fs::symlink(&d, d.join("a/back")).unwrap();
        let (files, timed_out) = walk(
            &d,
            Instant::now() + Duration::from_secs(60),
            &AtomicBool::new(false),
        );
        assert!(!timed_out);
        assert_eq!(
            files,
            vec![d.join("a/clip.mp4")],
            "the file once, not again through the link at every level"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_search_runs_on_its_own_thread_and_reports_back() {
        let d = dir("threaded");
        touch(&d.join("media/clip.mp4"), "x");
        let want = vec![
            PathBuf::from("/old/clip.mp4"),
            PathBuf::from("/old/gone.mp4"),
        ];
        let s = FolderSearch::start(d.clone(), want.clone(), Duration::from_secs(60));
        assert_eq!((s.root.as_path(), s.wanted), (d.as_path(), 2));
        let t0 = Instant::now();
        let result = loop {
            if let Some(r) = s.poll() {
                break r;
            }
            assert!(t0.elapsed() < Duration::from_secs(10), "it never finished");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(result.found.len(), 1);
        assert_eq!(result.found[&want[0]], d.join("media/clip.mp4"));
        assert!(!result.timed_out && !result.stopped);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_same_name_in_two_folders_picks_the_better_match() {
        let d = dir("ambiguous");
        touch(&d.join("a/act1/loop.mp4"), "1");
        touch(&d.join("a/act2/loop.mp4"), "2");
        touch(&d.join("b/loop.mp4"), "3");
        let want1 = PathBuf::from("/was/act2/loop.mp4");
        let want2 = PathBuf::from("/was/elsewhere/loop.mp4");
        let found = search_all(&d, &[want1.clone(), want2.clone()]);
        assert_eq!(
            found[&want1],
            d.join("a/act2/loop.mp4"),
            "the folder name matches"
        );
        // No folder matches: the shallowest wins, not an arbitrary one.
        assert_eq!(found[&want2], d.join("b/loop.mp4"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn relinking_changes_every_cue_that_used_the_file() {
        let d = dir("apply");
        touch(&d.join("new.mp4"), "x");
        let old = PathBuf::from("/old/a.mp4");
        let mut show = show_with(&[old.clone(), old.clone(), PathBuf::from("/old/b.mp4")]);
        let moved = HashMap::from([(old.clone(), d.join("new.mp4"))]);
        assert_eq!(apply(&mut show, &moved), 2);
        assert_eq!(file_of(&show, 0), d.join("new.mp4"));
        assert_eq!(file_of(&show, 1), d.join("new.mp4"));
        assert_eq!(file_of(&show, 2), PathBuf::from("/old/b.mp4"));
        assert_eq!(missing(&show).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn collecting_gives_clashing_names_a_number_and_shares_repeats() {
        let dest = Path::new("/dest");
        let files = vec![
            PathBuf::from("/a/clip.mp4"),
            PathBuf::from("/b/clip.mp4"),
            PathBuf::from("/a/clip.mp4"),
            PathBuf::from("/c/clip.mp4"),
            PathBuf::from("/a/tone.wav"),
        ];
        let plan = plan_collect(dest, &files);
        assert_eq!(
            plan,
            vec![
                (
                    PathBuf::from("/a/clip.mp4"),
                    PathBuf::from("/dest/clip.mp4")
                ),
                (
                    PathBuf::from("/b/clip.mp4"),
                    PathBuf::from("/dest/clip_2.mp4")
                ),
                (
                    PathBuf::from("/c/clip.mp4"),
                    PathBuf::from("/dest/clip_3.mp4")
                ),
                (
                    PathBuf::from("/a/tone.wav"),
                    PathBuf::from("/dest/tone.wav")
                ),
            ]
        );
    }

    #[test]
    fn collecting_never_overwrites_other_files_in_the_folder() {
        // Two shows share one media folder: the second must not replace the
        // first's clip.
        let d = dir("collect_keep");
        let dest = d.join("shared");
        touch(&dest.join("clip.mp4"), "first show");
        touch(&d.join("second/clip.mp4"), "second show");
        let src = d.join("second/clip.mp4");
        assert_eq!(
            plan_collect(&dest, std::slice::from_ref(&src)),
            vec![(src.clone(), dest.join("clip_2.mp4"))]
        );
        let got = collect(
            &dest,
            std::slice::from_ref(&src),
            &Arc::new(AtomicUsize::new(0)),
        );
        assert_eq!(got.copied, 1);
        assert_eq!(
            std::fs::read_to_string(dest.join("clip.mp4")).unwrap(),
            "first show",
            "the other show's file is untouched"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("clip_2.mp4")).unwrap(),
            "second show"
        );
        assert_eq!(got.moved[&src], dest.join("clip_2.mp4"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn collecting_copies_the_files_and_reports_what_it_could_not() {
        let d = dir("collect");
        touch(&d.join("x/clip.mp4"), "one");
        touch(&d.join("y/clip.mp4"), "two");
        touch(&d.join("y/tone.wav"), "tone");
        let dest = d.join("show/media");
        let files = vec![
            d.join("x/clip.mp4"),
            d.join("y/clip.mp4"),
            d.join("y/tone.wav"),
            d.join("y/tone.wav"),
            d.join("lost.mp4"),
        ];
        let progress = Arc::new(AtomicUsize::new(0));
        let got = collect(&dest, &files, &progress);
        assert_eq!(got.copied, 3);
        assert_eq!(got.failed.len(), 1);
        assert_eq!(got.failed[0].0, d.join("lost.mp4"));
        assert_eq!(
            std::fs::read_to_string(dest.join("clip.mp4")).unwrap(),
            "one"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("clip_2.mp4")).unwrap(),
            "two"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("tone.wav")).unwrap(),
            "tone"
        );
        assert_eq!(got.moved[&d.join("y/clip.mp4")], dest.join("clip_2.mp4"));
        assert_eq!(progress.load(Ordering::Relaxed), 4, "one per distinct file");
        // The originals are left alone.
        assert!(d.join("x/clip.mp4").is_file());

        // The show's cues now point into the folder, and nothing is missing.
        let mut show = show_with(&files[..4]);
        assert_eq!(apply(&mut show, &got.moved), 4);
        assert!(missing(&show).is_empty());
        // Doing it again changes nothing: the files are already there.
        let again = collect(
            &dest,
            &[dest.join("clip.mp4"), dest.join("clip_2.mp4")],
            &Arc::new(AtomicUsize::new(0)),
        );
        assert_eq!((again.copied, again.already_there), (0, 2));
        assert!(again.moved.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_name_that_collides_with_one_already_in_the_folder_is_renamed() {
        let d = dir("collide");
        touch(&d.join("src/clip.mp4"), "incoming");
        touch(&d.join("dest/clip.mp4"), "already here");
        let got = collect(
            &d.join("dest"),
            &[d.join("src/clip.mp4"), d.join("dest/clip.mp4")],
            &Arc::new(AtomicUsize::new(0)),
        );
        assert_eq!((got.copied, got.already_there), (1, 1));
        assert_eq!(
            std::fs::read_to_string(d.join("dest/clip.mp4")).unwrap(),
            "already here",
            "an existing file is never overwritten"
        );
        assert_eq!(
            std::fs::read_to_string(d.join("dest/clip_2.mp4")).unwrap(),
            "incoming"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_cues_with_files_are_considered() {
        let show = show_with(&[]);
        assert!(missing(&show).is_empty());
        assert!(matches!(show.cues[0].kind, CueKind::Wait(_)));
    }

    // ----- Searching the computer --------------------------------------------------

    fn names(list: &[&str]) -> HashSet<OsString> {
        list.iter().map(OsString::from).collect()
    }

    /// Wait for a search to finish.
    fn finish(s: &Search) -> SearchState {
        let t0 = Instant::now();
        loop {
            let st = s.state();
            if st.done {
                return st;
            }
            assert!(t0.elapsed().as_secs() < 20, "the search never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_search_finds_wanted_names_wherever_they_are() {
        let d = dir("scan");
        touch(&d.join("a/b/c/intro.mp4"), "x");
        touch(&d.join("z/intro.mp4"), "x");
        touch(&d.join("z/other.wav"), "x");
        touch(&d.join("z/unwanted.mov"), "x");
        let s = Search::start(
            vec![d.clone()],
            names(&["intro.mp4", "other.wav", "absent.png"]),
            SEARCH_BUDGET,
        );
        let st = finish(&s);
        assert!(!st.timed_out);
        assert_eq!(st.hits[&OsString::from("intro.mp4")].len(), 2);
        assert_eq!(
            st.hits[&OsString::from("other.wav")],
            vec![d.join("z/other.wav")]
        );
        assert!(!st.hits.contains_key(&OsString::from("absent.png")));
        assert!(
            !st.hits.contains_key(&OsString::from("unwanted.mov")),
            "only wanted names are kept"
        );
        assert!(st.folders >= 5, "{} folders", st.folders);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_search_skips_hidden_and_system_folders_and_reads_each_folder_once() {
        let d = dir("skip");
        touch(&d.join("media/clip.mp4"), "x");
        touch(&d.join(".cache/clip.mp4"), "x");
        touch(&d.join("node_modules/clip.mp4"), "x");
        touch(&d.join("AppData/clip.mp4"), "x");
        // The same folder given twice, and as a root inside another root.
        let s = Search::start(
            vec![d.clone(), d.join("media"), d.clone()],
            names(&["clip.mp4"]),
            SEARCH_BUDGET,
        );
        let st = finish(&s);
        assert_eq!(
            st.hits[&OsString::from("clip.mp4")],
            vec![d.join("media/clip.mp4")]
        );
        assert!(skip_dir(".git", false) && skip_dir("NODE_MODULES", false));
        assert!(skip_dir("Library", true) && !skip_dir("Library", false));
        assert!(!skip_dir("Music", true) && !skip_dir("act1", false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_search_stops_when_told_or_out_of_time() {
        let d = dir("stop");
        for i in 0..20 {
            touch(&d.join(format!("f{i}/clip.mp4")), "x");
        }
        // No time at all: it gives up at once and says so.
        let s = Search::start(vec![d.clone()], names(&["clip.mp4"]), Duration::ZERO);
        let st = finish(&s);
        assert!(st.timed_out && st.hits.is_empty());
        // Told to stop: it ends (it may have found some by then).
        let s = Search::start(vec![d.clone()], names(&["clip.mp4"]), SEARCH_BUDGET);
        s.stop();
        let st = finish(&s);
        assert!(!st.timed_out && st.hits.values().map(Vec::len).sum::<usize>() <= 20);
        // Dropping a search stops it too.
        let s = Search::start(vec![d.clone()], names(&["clip.mp4"]), SEARCH_BUDGET);
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn suggestions_are_ranked_best_first() {
        let want = PathBuf::from("/was/act2/loop.mp4");
        let hits = HashMap::from([(
            OsString::from("loop.mp4"),
            vec![
                PathBuf::from("/x/deep/er/loop.mp4"),
                PathBuf::from("/b/loop.mp4"),
                PathBuf::from("/a/act2/loop.mp4"),
                PathBuf::from("/a/act2/loop.mp4"),
            ],
        )]);
        let s = suggestions(&hits, &[want.clone(), PathBuf::from("/was/none.mp4")]);
        assert_eq!(s.len(), 1, "no hit, no suggestion");
        assert_eq!(
            s[&want],
            vec![
                PathBuf::from("/a/act2/loop.mp4"),
                PathBuf::from("/b/loop.mp4"),
                PathBuf::from("/x/deep/er/loop.mp4"),
            ],
            "matching folder first, then shallowest; repeats dropped"
        );
    }

    #[test]
    fn the_places_to_look_start_beside_the_show_and_are_real_folders() {
        let d = dir("roots");
        std::fs::create_dir_all(d.join("shows/hamlet")).unwrap();
        let roots = default_roots(Some(&d.join("shows/hamlet")));
        assert_eq!(roots[0], d.join("shows/hamlet"));
        assert_eq!(roots[1], d.join("shows"));
        assert!(roots.iter().all(|r| r.is_dir()), "{roots:?}");
        let unique: HashSet<_> = roots.iter().collect();
        assert_eq!(unique.len(), roots.len(), "no folder twice");
        // Without a show folder it still has somewhere to look, if there is a home.
        let _ = default_roots(None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_among_picks_the_cues_whose_files_are_in_the_set() {
        let mut show = Show::default();
        let gone = std::env::temp_dir().join("newq_nope_a.mp4");
        let here = std::env::temp_dir().join("newq_nope_b.mp4");
        for f in [&gone, &here] {
            let c = show.make_cue(
                crate::show::CueType::Video,
                Some(f.clone()),
                show.cues.len(),
            );
            show.cues.push(c);
        }
        let set: HashSet<PathBuf> = [gone.clone()].into();
        let found = missing_among(&show, &set);
        assert_eq!(found, vec![(show.cues[0].id, gone)]);
        assert!(missing_among(&show, &HashSet::new()).is_empty());
    }

    /// The displays' MPCDI files are the show's files: listed once however
    /// many displays use one (with the displays' names), missing ones found
    /// again by name and relinked (every display using it), copied with the
    /// media.
    #[test]
    fn displays_mpcdi_files_are_listed_once_found_relinked_and_collected() {
        let d = dir("mpcdi");
        let old = d.join("old/cal/wall.mpcdi");
        let mut show = Show::default();
        let second = show.add_display();
        show.outputs[0].name = "Left".into();
        show.outputs[1].name = "Right".into();
        show.outputs[0].mpcdi = Some(crate::show::MpcdiRef::new(old.clone(), "L".into()));
        show.outputs[1].mpcdi = Some(crate::show::MpcdiRef::new(old.clone(), "R".into()));
        assert_eq!(show.mpcdi_paths(), vec![old.clone()]);
        assert_eq!(
            mpcdi_files(&show),
            vec![(old.clone(), vec!["Left".to_string(), "Right".to_string()])]
        );
        assert_eq!(missing_files(&show), vec![old.clone()]);
        let gone: HashSet<PathBuf> = [old.clone()].into_iter().collect();
        assert_eq!(mpcdi_missing_among(&show, &gone), vec![old.clone()]);
        // Found again by name in another folder, and relinked.
        touch(&d.join("new/wall.mpcdi"), "a calibration");
        let found = search_all(&d.join("new"), &missing_files(&show));
        let linked = relink(&mut show, &found);
        assert_eq!(linked.displays, 2);
        assert_eq!(linked.words(), "2 displays' MPCDI files");
        let new = d.join("new/wall.mpcdi");
        assert_eq!(show.mpcdi_paths(), vec![new.clone()]);
        assert_eq!(
            show.output(second).unwrap().mpcdi.as_ref().unwrap().region,
            "R"
        );
        assert!(missing_files(&show).is_empty());
        // Collected as a cue's file is.
        let progress = Arc::new(AtomicUsize::new(0));
        let got = collect(&d.join("together"), &show.mpcdi_paths(), &progress);
        assert_eq!(got.copied, 1);
        assert!(d.join("together/wall.mpcdi").is_file());
        assert_eq!(apply_mpcdi(&mut show, &got.moved), 2);
        assert_eq!(show.mpcdi_paths(), vec![d.join("together/wall.mpcdi")]);
        std::fs::remove_dir_all(&d).ok();
    }

    /// A mask file (`show::masks`) is the show's media as a cue's file is:
    /// listed once with its cues (and a template's), missing, found again,
    /// relinked, collected; it travels in the manifest.
    #[test]
    fn mask_files_are_listed_once_found_relinked_collected_and_travel() {
        let d = dir("masks");
        let old = d.join("old/masks/oval.png");
        let mut show = show_with(&[d.join("a.mp4"), d.join("b.mp4")]);
        for c in show.cues.iter_mut().take(2) {
            c.kind.media_mut().unwrap().mask.picture =
                Some(crate::show::MaskPicture::file(old.clone()));
        }
        show.cues[0].number = "1".into();
        show.cues[0].name = "Sky".into();
        show.cues[1].number = "2".into();
        show.cues[1].name = "Sea".into();
        let mut t = show.make_cue(crate::show::CueType::Image, None, 0);
        t.kind.media_mut().unwrap().mask.picture =
            Some(crate::show::MaskPicture::file(d.join("old/masks/t.png")));
        show.templates.push(t);
        assert_eq!(show.mask_paths(), vec![old.clone()]);
        assert_eq!(
            mask_files(&show),
            vec![
                (old.clone(), vec!["1 Sky".to_string(), "2 Sea".to_string()]),
                (
                    d.join("old/masks/t.png"),
                    vec!["the Image template".to_string()]
                ),
            ]
        );
        assert!(missing_files(&show).contains(&old));
        let gone: HashSet<PathBuf> = [old.clone()].into_iter().collect();
        assert_eq!(mask_missing_among(&show, &gone), vec![old.clone()]);
        // In the manifest the other computers fetch, as the cues' own files.
        assert!(crate::net::store::manifest::media_paths(&show).contains(&old));
        // Found again by name in another folder, and relinked.
        touch(&d.join("new/oval.png"), "a mask");
        touch(&d.join("new/t.png"), "a template's mask");
        let found = search_all(&d.join("new"), &missing_files(&show));
        let linked = relink(&mut show, &found);
        assert_eq!(linked.masks, 2);
        assert_eq!(linked.templates, 1, "the template's mask counted");
        assert!(
            linked.words().ends_with("2 cues' mask files"),
            "{}",
            linked.words()
        );
        let new = d.join("new/oval.png");
        assert_eq!(show.mask_paths(), vec![new.clone()]);
        assert_eq!(show.template_mask_paths(), vec![d.join("new/t.png")]);
        // Collected as a cue's file is.
        let progress = Arc::new(AtomicUsize::new(0));
        let files = collect_files(&show);
        assert!(files.contains(&new) && files.contains(&d.join("new/t.png")));
        let got = collect(&d.join("together"), &mask_paths(&show), &progress);
        assert_eq!(got.copied, 2);
        assert_eq!(apply_masks(&mut show, &got.moved), (2, 1));
        assert_eq!(show.mask_paths(), vec![d.join("together/oval.png")]);
        assert_eq!(show.template_mask_paths(), vec![d.join("together/t.png")]);
        std::fs::remove_dir_all(&d).ok();
    }

    /// A file one cue plays and another uses as its mask is one file: listed
    /// and counted once (as the cue's), and moved for both.
    #[test]
    fn a_file_played_and_used_as_a_mask_is_one_file() {
        let d = dir("mask_and_picture");
        let f = d.join("old/oval.png");
        let mut show = show_with(&[f.clone(), d.join("b.mp4")]);
        show.cues[1].kind.media_mut().unwrap().mask.picture =
            Some(crate::show::MaskPicture::file(f.clone()));
        assert!(mask_paths(&show).is_empty(), "listed as the cue's");
        assert!(mask_files(&show).is_empty());
        let missing = missing_files(&show);
        assert_eq!(missing.iter().filter(|p| **p == f).count(), 1);
        let new = d.join("new/oval.png");
        let linked = relink(&mut show, &HashMap::from([(f.clone(), new.clone())]));
        assert_eq!((linked.cues, linked.masks), (1, 1));
        assert_eq!(show.mask_paths(), vec![new]);
    }

    /// `count` frames `shot_0001.png …` in `folder`, each a little different.
    fn frames(folder: &Path, first: u32, count: u32) -> PathBuf {
        for n in first..first + count {
            touch(
                &folder.join(format!("shot_{n:04}.png")),
                &format!("frame {n}"),
            );
        }
        folder.join("shot_%04d.png")
    }

    fn sequence_show(file: &Path, start: u32, count: u32) -> Show {
        let mut show = show_with(&[file.to_path_buf()]);
        show.cues[0].kind.media_mut().unwrap().sequence = Some(crate::show::ImageSequence {
            start,
            count,
            fps: 24.0,
        });
        show
    }

    #[test]
    fn a_sequence_is_missing_by_its_first_frame_when_any_frame_is_gone() {
        let d = dir("seq_missing");
        let file = frames(&d.join("render"), 1, 6);
        let show = sequence_show(&file, 1, 6);
        assert!(missing(&show).is_empty());
        assert!(missing_files(&show).is_empty());
        std::fs::remove_file(d.join("render/shot_0004.png")).unwrap();
        let first = d.join("render/shot_0001.png");
        // On the main loop a sequence is looked at as a file is (its first
        // and last frames): a frame gone from the middle is the check's to
        // find, on its thread, by one listing.
        assert!(missing(&show).is_empty());
        std::fs::remove_file(d.join("render/shot_0006.png")).unwrap();
        assert_eq!(missing(&show), vec![(show.cues[0].id, first.clone())]);
        assert_eq!(missing_files(&show), vec![first.clone()]);
        // As the control window's check finds it: missing by its pattern,
        // looked for by its first frame.
        let gone = HashSet::from([file.clone()]);
        assert_eq!(
            missing_among(&show, &gone),
            vec![(show.cues[0].id, first.clone())]
        );
        assert!(missing_among(&show, &HashSet::from([first.clone()])).is_empty());
        // One listing says how much of it is there.
        let mut l = sequence::Listing::default();
        let on = l.on_disk(&file, &show.cues[0].kind.media().unwrap().sequence.unwrap());
        assert_eq!(on.frames, 4);
        assert_eq!(on.bytes, 4 * "frame 1".len() as u64);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_moved_sequence_is_found_by_its_first_frame_and_relinked_whole() {
        let d = dir("seq_found");
        let old = d.join("old/render/shot_%04d.png");
        let show_frames = |s: &Show| {
            let m = s.cues[0].kind.media().unwrap();
            (m.file.clone(), m.sequence.unwrap())
        };
        let mut show = sequence_show(&old, 1, 6);
        // It moved: the same frames, in another folder.
        let new = frames(&d.join("moved/render"), 1, 6);
        let wanted = missing_files(&show);
        assert_eq!(wanted, vec![d.join("old/render/shot_0001.png")]);
        // The folder search finds the first frame by its name.
        let found = search_all(&d.join("moved"), &wanted);
        assert_eq!(found[&wanted[0]], d.join("moved/render/shot_0001.png"));
        let linked = relink(&mut show, &found);
        assert_eq!(linked.cues, 1);
        let (file, seq) = show_frames(&show);
        assert_eq!(file, new);
        assert_eq!((seq.start, seq.count, seq.fps), (1, 6, 24.0));
        assert!(missing(&show).is_empty());
        // Located by hand with any of its frames: the sequence it is part
        // of, as the dialog's thread found it there (two more frames).
        frames(&d.join("elsewhere"), 1, 8);
        let mut show = sequence_show(&old, 1, 6);
        let picked = d.join("elsewhere/shot_0005.png");
        let moved = HashMap::from([(old.clone(), picked.clone())]);
        let found = HashMap::from([(picked.clone(), sequence::detect(&picked).unwrap())]);
        assert_eq!(apply_found(&mut show, &moved, &found), 1);
        let (file, seq) = show_frames(&show);
        assert_eq!(file, d.join("elsewhere/shot_%04d.png"));
        assert_eq!((seq.start, seq.count), (1, 8));
        // Without it (nothing read on the main loop): the pattern its name
        // has, in its folder, the frames as they were.
        let mut show = sequence_show(&old, 1, 6);
        let listed = sequence::LISTED.with(|l| l.get());
        assert_eq!(apply(&mut show, &moved), 1);
        assert_eq!(
            sequence::LISTED.with(|l| l.get()),
            listed,
            "no folder listed"
        );
        let (file, seq) = show_frames(&show);
        assert_eq!(file, d.join("elsewhere/shot_%04d.png"));
        assert_eq!((seq.start, seq.count), (1, 6));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn copying_the_media_together_copies_a_sequence_whole_into_its_own_folder() {
        let d = dir("seq_collect");
        let file = frames(&d.join("render"), 3, 5);
        // A film beside it, and something else already called "shot" in
        // the folder the media goes to.
        touch(&d.join("film.mp4"), "film");
        let mut show = sequence_show(&file, 3, 5);
        let c = show.make_cue(CueType::Video, Some(d.join("film.mp4")), 0);
        show.cues.insert(0, c);
        let dest = d.join("together");
        touch(&dest.join("shot/notes.txt"), "someone else's");
        let seqs = crate::net::store::manifest::sequences(&show);
        let files = vec![d.join("film.mp4")];
        let progress = Arc::new(AtomicUsize::new(0));
        let mut out = collect_with_models(&dest, &files, &[], &progress);
        collect_sequences(&mut out, &dest, &seqs, &progress);
        assert!(out.failed.is_empty(), "{:?}", out.failed);
        assert_eq!(out.copied, 6);
        assert_eq!(progress.load(Ordering::Relaxed), 6);
        for n in 3..8 {
            let name = format!("shot_{n:04}.png");
            assert_eq!(
                std::fs::read_to_string(dest.join("shot_2").join(&name)).unwrap(),
                format!("frame {n}")
            );
        }
        let linked = relink(&mut show, &out.moved);
        assert_eq!(linked.cues, 2);
        let m = show.cues[1].kind.media().unwrap();
        assert_eq!(m.file, dest.join("shot_2/shot_%04d.png"));
        assert_eq!(m.sequence.unwrap().start, 3);
        assert_eq!(m.sequence.unwrap().count, 5);
        assert!(missing(&show).is_empty());
        // Copied again: the copy is already there, nothing doubled.
        let mut again = Collected::default();
        collect_sequences(
            &mut again,
            &dest,
            &crate::net::store::manifest::sequences(&show),
            &Arc::new(AtomicUsize::new(0)),
        );
        assert_eq!((again.copied, again.already_there), (0, 5));
        assert!(again.moved.is_empty());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_show_without_sequences_is_listed_relinked_and_copied_as_before() {
        let d = dir("seq_none");
        touch(&d.join("a.mp4"), "a");
        let mut show = show_with(&[d.join("a.mp4"), d.join("gone.mp4")]);
        assert_eq!(missing(&show), vec![(show.cues[1].id, d.join("gone.mp4"))]);
        assert_eq!(sought(show.cues[0].kind.media().unwrap()), d.join("a.mp4"));
        touch(&d.join("new/gone.mp4"), "g");
        let moved = HashMap::from([(d.join("gone.mp4"), d.join("new/gone.mp4"))]);
        assert_eq!(apply(&mut show, &moved), 1);
        assert_eq!(file_of(&show, 1), d.join("new/gone.mp4"));
        assert!(crate::net::store::manifest::sequences(&show).is_empty());
        let mut out = Collected::default();
        collect_sequences(
            &mut out,
            &d.join("dest"),
            &[],
            &Arc::new(AtomicUsize::new(0)),
        );
        assert_eq!(out, Collected::default());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_sequence_with_a_frame_gone_is_never_its_own_suggestion_nor_cut_short() {
        let d = dir("seq_gap");
        let file = frames(&d.join("render"), 1, 6);
        let mut show = sequence_show(&file, 1, 6);
        std::fs::remove_file(d.join("render/shot_0004.png")).unwrap();
        let first = d.join("render/shot_0001.png");
        // (As the check on its thread finds it.)
        assert_eq!(
            missing_among(&show, &HashSet::from([file.clone()]))[0].1,
            first
        );
        // Its first frame is still there: found, but no suggestion for itself.
        let hits = HashMap::from([(OsString::from("shot_0001.png"), vec![first.clone()])]);
        assert!(suggestions(&hits, std::slice::from_ref(&first)).is_empty());
        assert!(search_all(&d, std::slice::from_ref(&first)).is_empty());
        // Pointed at a copy that lacks a frame too: the pattern moves, the
        // frames stay six, and it is still said to be missing.
        let elsewhere = frames(&d.join("copy"), 1, 6);
        std::fs::remove_file(d.join("copy/shot_0005.png")).unwrap();
        let picked = d.join("copy/shot_0002.png");
        let moved = HashMap::from([(file.clone(), picked.clone())]);
        let found = HashMap::from([(picked.clone(), sequence::detect(&picked).unwrap())]);
        assert_eq!(apply_found(&mut show, &moved, &found), 1);
        let m = show.cues[0].kind.media().unwrap();
        assert_eq!(m.file, elsewhere);
        assert_eq!(
            m.sequence.unwrap().count,
            6,
            "not cut to the run before the gap"
        );
        let mut l = sequence::Listing::default();
        assert!(
            !l.all_there(&m.file, &m.sequence.unwrap()),
            "still said missing"
        );
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn another_sequence_of_frames_the_same_length_is_never_taken_for_the_copy() {
        // Uncompressed frames (DPX, TGA, BMP) are all the same length: two
        // sequences whose frames are, go into two folders, and a frame
        // rendered again since the last copy is copied again.
        let d = dir("seq_same_len");
        let a = d.join("a/shot_%04d.png");
        let b = d.join("b/shot_%04d.png");
        for n in 1..=3 {
            touch(&d.join(format!("a/shot_{n:04}.png")), &format!("A{n}"));
            touch(&d.join(format!("b/shot_{n:04}.png")), &format!("B{n}"));
        }
        let seq = crate::show::ImageSequence {
            start: 1,
            count: 3,
            fps: 25.0,
        };
        let dest = d.join("together");
        let p = Arc::new(AtomicUsize::new(0));
        let mut out = Collected::default();
        collect_sequences(&mut out, &dest, &[(a.clone(), seq)], &p);
        let mut out = Collected::default();
        collect_sequences(&mut out, &dest, &[(b.clone(), seq)], &p);
        assert_eq!(out.copied, 3, "b is copied, not taken for a's copy");
        assert_eq!(
            out.moved[&d.join("b/shot_0001.png")],
            dest.join("shot_2/shot_0001.png")
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("shot/shot_0002.png")).unwrap(),
            "A2"
        );
        // a's frame 2 rendered again, the same length: copied again into a's.
        touch(&d.join("a/shot_0002.png"), "Z2");
        let mut out = Collected::default();
        collect_sequences(&mut out, &dest, &[(a.clone(), seq)], &p);
        assert_eq!((out.copied, out.already_there), (1, 2));
        assert_eq!(
            std::fs::read_to_string(dest.join("shot/shot_0002.png")).unwrap(),
            "Z2"
        );
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_picture_cue_of_a_sequences_first_frame_is_neither_missing_nor_moved_with_it() {
        let d = dir("seq_and_picture");
        let file = frames(&d.join("render"), 1, 4);
        let mut show = sequence_show(&file, 1, 4);
        let first = d.join("render/shot_0001.png");
        let pic = show.make_cue(CueType::Image, Some(first.clone()), 1);
        show.cues.insert(1, pic);
        // The check finds a frame gone from the sequence: its pattern.
        let gone = HashSet::from([file.clone()]);
        let listed = missing_among(&show, &gone);
        assert_eq!(
            listed,
            vec![(show.cues[0].id, first.clone())],
            "not the picture"
        );
        // Found elsewhere by its first frame's name: the sequence moves,
        // the picture (whose file is there) stays.
        frames(&d.join("new"), 1, 4);
        let found = HashMap::from([(first.clone(), d.join("new/shot_0001.png"))]);
        let linked = relink(&mut show, &found);
        assert_eq!(linked.cues, 1);
        assert_eq!(
            show.cues[0].kind.media().unwrap().file,
            d.join("new/shot_%04d.png")
        );
        assert_eq!(show.cues[1].kind.media().unwrap().file, first);
        std::fs::remove_dir_all(&d).ok();
    }
}
