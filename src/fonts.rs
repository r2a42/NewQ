//! Fonts for text cues: the ones installed on this computer (found once, on
//! a thread: `warm`), the font files a show adds (a text cue's `media.file`,
//! read on the drawing thread through `net::media::local_path`, R20), and the
//! ones egui ships with, which draw what a chosen font can't (a family this
//! computer lacks, a file still on its way, a character the font hasn't).
//!
//! Every face is read from its file once and kept (`Library::load`), so a
//! clock drawn each second reads no file. A file is read into memory once
//! (never mapped: a share that drops while mapped kills the process) and its
//! faces (a collection's several) are made over that one copy (`SharedFace`).

use crate::show::text_style::{BOLD, REGULAR, TextFont, bolder};
use ab_glyph::{Font, FontArc, FontRef, GlyphId, Outline};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// The fonts egui ships with, in the order it prefers them, so a character
/// missing from one (a symbol, say) is looked for in the next.
pub fn bundled() -> &'static [FontArc] {
    static FONTS: OnceLock<Vec<FontArc>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let defs = egui::FontDefinitions::default();
        let names = defs
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        names
            .iter()
            .filter_map(|n| defs.font_data.get(n))
            .filter_map(|d| FontArc::try_from_vec(d.font.to_vec()).ok())
            .collect()
    })
}

/// A font file's bytes, read once and shared by every face made from it (and
/// by the font database, for a show's font file).
type Bytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

self_cell::self_cell!(
    /// One face of a font file, over the file's shared bytes.
    struct SharedFace {
        owner: Bytes,
        #[covariant]
        dependent: FontRef,
    }
);

impl SharedFace {
    fn open(bytes: Bytes, index: u32) -> Option<SharedFace> {
        SharedFace::try_new(bytes, |b| {
            FontRef::try_from_slice_and_index((**b).as_ref(), index)
        })
        .ok()
    }
}

impl Font for SharedFace {
    fn units_per_em(&self) -> Option<f32> {
        self.borrow_dependent().units_per_em()
    }
    fn ascent_unscaled(&self) -> f32 {
        self.borrow_dependent().ascent_unscaled()
    }
    fn descent_unscaled(&self) -> f32 {
        self.borrow_dependent().descent_unscaled()
    }
    fn line_gap_unscaled(&self) -> f32 {
        self.borrow_dependent().line_gap_unscaled()
    }
    fn italic_angle(&self) -> f32 {
        self.borrow_dependent().italic_angle()
    }
    fn glyph_id(&self, c: char) -> GlyphId {
        self.borrow_dependent().glyph_id(c)
    }
    fn h_advance_unscaled(&self, id: GlyphId) -> f32 {
        self.borrow_dependent().h_advance_unscaled(id)
    }
    fn h_side_bearing_unscaled(&self, id: GlyphId) -> f32 {
        self.borrow_dependent().h_side_bearing_unscaled(id)
    }
    fn v_advance_unscaled(&self, id: GlyphId) -> f32 {
        self.borrow_dependent().v_advance_unscaled(id)
    }
    fn v_side_bearing_unscaled(&self, id: GlyphId) -> f32 {
        self.borrow_dependent().v_side_bearing_unscaled(id)
    }
    fn kern_unscaled(&self, first: GlyphId, second: GlyphId) -> f32 {
        self.borrow_dependent().kern_unscaled(first, second)
    }
    fn outline(&self, id: GlyphId) -> Option<Outline> {
        self.borrow_dependent().outline(id)
    }
    fn glyph_count(&self) -> usize {
        self.borrow_dependent().glyph_count()
    }
    fn codepoint_ids(&self) -> ab_glyph::CodepointIdIter<'_> {
        self.borrow_dependent().codepoint_ids()
    }
    fn glyph_raster_image2(&self, id: GlyphId, size: u16) -> Option<ab_glyph::v2::GlyphImage<'_>> {
        self.borrow_dependent().glyph_raster_image2(id, size)
    }
    fn glyph_svg_image(&self, id: GlyphId) -> Option<ab_glyph::GlyphSvg<'_>> {
        self.borrow_dependent().glyph_svg_image(id)
    }
    fn font_data(&self) -> &[u8] {
        self.borrow_dependent().font_data()
    }
}

/// What NewQ's own font is called, where a font is chosen.
pub const OWN_FONT: &str = "NewQ's own font";

/// A face of a family: its weight and whether it is italic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Style {
    pub weight: u16,
    pub italic: bool,
}

impl Style {
    /// "Light Italic", "Bold", "Regular".
    pub fn label(self) -> String {
        let w = weight_name(self.weight);
        match (self.italic, w) {
            (true, "Regular") => "Italic".into(),
            (true, w) => format!("{w} Italic"),
            (false, w) => w.into(),
        }
    }
}

/// The usual name of a weight.
pub fn weight_name(w: u16) -> &'static str {
    match w {
        0..=149 => "Thin",
        150..=249 => "ExtraLight",
        250..=349 => "Light",
        350..=449 => "Regular",
        450..=549 => "Medium",
        550..=649 => "SemiBold",
        650..=749 => "Bold",
        750..=849 => "ExtraBold",
        _ => "Black",
    }
}

/// A family and the faces it has, lightest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Family {
    pub name: String,
    pub styles: Vec<Style>,
}

/// The faces found in some fonts (this computer's, or a font file's), and
/// those of them read so far.
pub struct Library {
    db: fontdb::Database,
    loaded: Mutex<HashMap<fontdb::ID, Option<FontArc>>>,
    /// The files read for those faces, each once (a collection's faces
    /// share it).
    files: Mutex<HashMap<PathBuf, Option<Bytes>>>,
    families: Vec<Family>,
    /// Where each family is in `families`, by name (asked each frame).
    by_name: HashMap<String, usize>,
}

/// A face found for a style, and what has to be made up for it: letters
/// thickened (no face that heavy) or slanted (no italic face).
#[derive(Clone)]
pub struct Face {
    pub font: FontArc,
    pub fake_bold: bool,
    pub fake_italic: bool,
}

impl Library {
    fn new(db: fontdb::Database) -> Library {
        let mut by: HashMap<String, HashSet<Style>> = HashMap::new();
        for f in db.faces() {
            let Some((name, _)) = f.families.first() else {
                continue;
            };
            by.entry(name.clone()).or_default().insert(Style {
                weight: f.weight.0,
                italic: f.style != fontdb::Style::Normal,
            });
        }
        let mut families: Vec<Family> = by
            .into_iter()
            .map(|(name, styles)| {
                let mut styles: Vec<Style> = styles.into_iter().collect();
                styles.sort();
                Family { name, styles }
            })
            .collect();
        families.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.name.cmp(&b.name))
        });
        let by_name = families
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.clone(), i))
            .collect();
        Library {
            db,
            loaded: Mutex::new(HashMap::new()),
            files: Mutex::new(HashMap::new()),
            families,
            by_name,
        }
    }

    /// The families, by name.
    pub fn families(&self) -> &[Family] {
        &self.families
    }

    pub fn has_family(&self, name: &str) -> bool {
        self.family(name).is_some()
    }

    pub fn family(&self, name: &str) -> Option<&Family> {
        self.by_name.get(name).map(|&i| &self.families[i])
    }

    /// The face of `family` (None: the first family) nearest `weight` and
    /// `italic`, as CSS picks one.
    pub fn face(&self, family: Option<&str>, weight: u16, italic: bool) -> Option<Face> {
        let name = match family {
            Some(f) => f,
            None => &self.families.first()?.name,
        };
        let families = [fontdb::Family::Name(name)];
        let id = self.db.query(&fontdb::Query {
            families: &families,
            weight: fontdb::Weight(weight),
            stretch: fontdb::Stretch::Normal,
            style: if italic {
                fontdb::Style::Italic
            } else {
                fontdb::Style::Normal
            },
        })?;
        let info = self.db.face(id)?;
        let font = self.load(id)?;
        Some(Face {
            font,
            // A bold asked of a family with nothing near as heavy.
            fake_bold: fake_bold(info.weight.0, weight),
            fake_italic: italic && info.style == fontdb::Style::Normal,
        })
    }

    /// A face's font, read once, over its file's bytes (read once too).
    fn load(&self, id: fontdb::ID) -> Option<FontArc> {
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        loaded
            .entry(id)
            .or_insert_with(|| {
                let (source, index) = self.db.face_source(id)?;
                let bytes = match source {
                    fontdb::Source::Binary(b) => b,
                    fontdb::Source::File(path) => self.bytes(&path)?,
                    // (Only made by `make_shared_face_data`, which NewQ never
                    // calls: read it as a file all the same, never kept mapped.)
                    fontdb::Source::SharedFile(path, _) => self.bytes(&path)?,
                };
                SharedFace::open(bytes, index).map(FontArc::new)
            })
            .clone()
    }

    /// The bytes of the font file at `path`, read whole once.
    fn bytes(&self, path: &Path) -> Option<Bytes> {
        let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
        files
            .entry(path.to_path_buf())
            .or_insert_with(|| match std::fs::read(path) {
                Ok(data) => Some(Arc::new(data) as Bytes),
                Err(e) => {
                    log::warn!("{} can't be read: {e}", path.display());
                    None
                }
            })
            .clone()
    }
}

/// Whether letters asked for at `want`, drawn from a face of weight `have`,
/// are thickened: a bold asked of a family with nothing near as heavy. (A
/// font's weight is any u16 a file says.)
fn fake_bold(have: u16, want: u16) -> bool {
    want >= BOLD && have.saturating_add(150) < want
}

static SYSTEM: OnceLock<Library> = OnceLock::new();
static WARMING: AtomicBool = AtomicBool::new(false);

/// This computer's fonts: found the first time asked, which can take a
/// second or more (call it on a thread, or `warm` it first).
pub fn system() -> &'static Library {
    found_in(&SYSTEM, || {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db
    })
}

/// The fonts `scan` finds, in `slot` (found once).
fn found_in(slot: &OnceLock<Library>, scan: impl FnOnce() -> fontdb::Database) -> &Library {
    slot.get_or_init(|| {
        let start = std::time::Instant::now();
        let lib = Library::new(scan());
        log::info!(
            "{} families on this computer, found in {} ms",
            lib.families.len(),
            start.elapsed().as_millis()
        );
        lib
    })
}

/// This computer's fonts, if they have been found; else None, and they are
/// looked for on a thread.
pub fn system_if_ready() -> Option<&'static Library> {
    let ready = SYSTEM.get();
    if ready.is_none() {
        warm();
    }
    ready
}

/// Look for this computer's fonts on a thread (once).
pub fn warm() {
    warm_into(&SYSTEM, &WARMING, system);
}

/// Fill `slot` on a thread (`find`), once. A search that dies (a panic) is
/// remembered as no fonts found: the families' list isn't left saying it is
/// looking, nor looked for again each frame; cues are drawn in NewQ's own.
fn warm_into(
    slot: &'static OnceLock<Library>,
    warming: &'static AtomicBool,
    find: fn() -> &'static Library,
) {
    if slot.get().is_some() || warming.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("fonts".into())
        .spawn(move || {
            let _said = crate::crash::OnPanic(|| {
                log::warn!("looking for the fonts stopped: NewQ's own font is used");
                let _ = slot.set(Library::new(fontdb::Database::new()));
            });
            find();
        });
    if spawned.is_err() {
        warming.store(false, Ordering::Release);
    }
}

/// A font file's faces, by the file's path here, its length and time.
type FileKey = (PathBuf, u64, Option<std::time::SystemTime>);

/// A font file read: as it was then, what was in it, and when it was last
/// asked for.
struct Read {
    key: FileKey,
    lib: Option<Arc<Library>>,
    used: std::time::Instant,
}

/// The font files read, by path.
type FileCache = Mutex<HashMap<PathBuf, Read>>;

/// A font file nothing has asked for in this long is let go (a cue on
/// screen asks each time it is drawn; the inspector every few seconds).
const UNUSED_FOR: std::time::Duration = std::time::Duration::from_secs(600);

/// Let go of the font files not asked for since `UNUSED_FOR` before `now`.
fn trim_files(files: &mut HashMap<PathBuf, Read>, now: std::time::Instant) {
    files.retain(|_, r| now.saturating_duration_since(r.used) < UNUSED_FOR);
}

fn file_cache() -> &'static FileCache {
    static FILES: OnceLock<FileCache> = OnceLock::new();
    FILES.get_or_init(Default::default)
}

/// The faces in the font file at `path` (a path on this computer), read once
/// while the file stays as it is. None: no font could be read from it.
pub fn file(path: &Path) -> Option<Arc<Library>> {
    let now = std::time::Instant::now();
    let Ok(meta) = std::fs::metadata(path) else {
        // Out of reach now (a share or a drive gone mid-show): what was read
        // of it is in memory, and goes on being drawn with.
        let mut files = file_cache().lock().unwrap_or_else(|e| e.into_inner());
        return files.get_mut(path).and_then(|r| {
            r.used = now;
            r.lib.clone()
        });
    };
    let key: FileKey = (path.to_path_buf(), meta.len(), meta.modified().ok());
    {
        let mut files = file_cache().lock().unwrap_or_else(|e| e.into_inner());
        trim_files(&mut files, now);
        if let Some(r) = files.get_mut(path)
            && r.key == key
        {
            r.used = now;
            return r.lib.clone();
        }
    }
    let mut db = fontdb::Database::new();
    // Read whole, once: the faces are made over this copy (`Library::load`).
    let read = std::fs::read(path).map(|data| {
        db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
    });
    let lib = match read {
        Ok(()) if !db.is_empty() => Some(Arc::new(Library::new(db))),
        Ok(()) => {
            log::warn!("no font in {}", path.display());
            None
        }
        Err(e) => {
            log::warn!("{} can't be read: {e}", path.display());
            None
        }
    };
    file_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            path.to_path_buf(),
            Read {
                key,
                lib: lib.clone(),
                used: now,
            },
        );
    lib
}

/// What a font file holds, for the inspector: read on a thread the first
/// time (it may be on a share that hangs), then from what was read.
pub enum Looked {
    Reading,
    Read(Arc<Library>),
    Unreadable,
}

/// A font file is looked at again this soon while it is asked about (it may
/// arrive from the primary, be replaced or relinked); twice as long each
/// time it is found as it was, up to `LOOK_MOST`.
const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(2);
const LOOK_MOST: std::time::Duration = std::time::Duration::from_secs(30);

/// When to look at a font file again, after `every`: later if it was found
/// as it was (`same`), soon again if it changed.
fn next_look(every: std::time::Duration, same: bool) -> std::time::Duration {
    if same {
        (every * 2).min(LOOK_MOST)
    } else {
        LOOK_EVERY
    }
}

/// Whether a look at a font file found what the last one did, readable: only
/// then is it looked at later and later (one not readable yet may be
/// arriving).
fn same_fonts(was: &Option<Option<Arc<Library>>>, now: &Option<Arc<Library>>) -> bool {
    matches!((was, now), (Some(Some(a)), Some(b)) if Arc::ptr_eq(a, b))
}

/// A font file the inspector hasn't asked about for this long is forgotten.
const FORGET_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// The font files the inspector has asked about (`look_at_file`), by the
/// path the show names.
fn asked() -> &'static Mutex<HashMap<PathBuf, Seen>> {
    static ASKED: OnceLock<Mutex<HashMap<PathBuf, Seen>>> = OnceLock::new();
    ASKED.get_or_init(Default::default)
}

/// Whether a text cue's `family` stays when its font file becomes `file` (a
/// path the show names): only when that file has already been read here and
/// has it. A file not read yet isn't read now (it may be on a share that
/// hangs: `look_at_file`), so the family is cleared and the cue draws in the
/// file's first family.
pub fn keeps_family(family: &str, file: &Path) -> bool {
    if family.is_empty() || file.as_os_str().is_empty() {
        return true;
    }
    let map = asked().lock().unwrap_or_else(|e| e.into_inner());
    map.get(file)
        .and_then(|s| s.found.as_ref())
        .and_then(|f| f.as_ref())
        .is_some_and(|lib| lib.has_family(family))
}

/// What was last found of a font file, when it was looked at and asked
/// for, and how long until it is looked at again.
struct Seen {
    found: Option<Option<Arc<Library>>>,
    looked: std::time::Instant,
    wanted: std::time::Instant,
    every: std::time::Duration,
    busy: bool,
}

/// The font file a show names (`show_path`), as this computer has it (R20:
/// through `net::media::local_path`), read on a thread: what was last found
/// (looked at again every `LOOK_EVERY`; the faces themselves are read once
/// while the file stays the same, `file`).
pub fn look_at_file(show_path: &Path) -> Looked {
    look_with(asked(), show_path, |p| {
        crate::net::media::local_path(p).here().and_then(file)
    })
}

/// `look_at_file`, with the map it keeps what it found in and how a file is
/// read (`read`, on a thread).
fn look_with(
    asked: &'static Mutex<HashMap<PathBuf, Seen>>,
    show_path: &Path,
    read: fn(&Path) -> Option<Arc<Library>>,
) -> Looked {
    let mut map = asked.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    map.retain(|p, s| p == show_path || now.saturating_duration_since(s.wanted) < FORGET_AFTER);
    let seen = map.entry(show_path.to_path_buf()).or_insert(Seen {
        found: None,
        looked: now,
        wanted: now,
        every: LOOK_EVERY,
        busy: false,
    });
    seen.wanted = now;
    let due = seen.found.is_none() || now.saturating_duration_since(seen.looked) >= seen.every;
    let answer = match &seen.found {
        Some(Some(lib)) => Looked::Read(lib.clone()),
        Some(None) => Looked::Unreadable,
        None => Looked::Reading,
    };
    if due && !seen.busy {
        seen.busy = true;
        seen.looked = now;
        let p = show_path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("font-file".into())
            .spawn(move || {
                let q = p.clone();
                // A file whose reading panics is unreadable, and isn't read
                // again each frame: looked at later and later.
                let _said = crate::crash::OnPanic(move || {
                    log::warn!("reading a font file stopped");
                    let mut map = asked.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(s) = map.get_mut(&q) {
                        s.found = Some(None);
                        s.every = next_look(s.every, true);
                        s.busy = false;
                    }
                });
                let lib = read(&p);
                let mut map = asked.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(s) = map.get_mut(&p) {
                    // Later and later only while the same fonts are found: a
                    // file not readable yet (still arriving) is looked at
                    // again soon.
                    s.every = next_look(s.every, same_fonts(&s.found, &lib));
                    s.found = Some(lib);
                    s.busy = false;
                }
            });
        if spawned.is_err() {
            seen.busy = false;
        }
    }
    answer
}

/// The faces a text cue draws with: regular, bold, italic and bold italic
/// (`index`), then NewQ's own fonts for the characters they lack.
pub struct Faces {
    /// The fonts, the cue's faces first, then the bundled ones.
    pub fonts: Vec<FontArc>,
    /// Which of `fonts` each style draws with, and what it makes up.
    faces: [(usize, bool, bool); 4],
    /// Where the bundled fonts start in `fonts`.
    pub bundled_from: usize,
    /// Why the chosen font isn't used, if it isn't.
    pub fell_back: Option<String>,
}

impl Faces {
    /// The index of a style: bold and italic.
    pub fn index(bold: bool, italic: bool) -> usize {
        usize::from(bold) | (usize::from(italic) << 1)
    }

    /// The font (in `fonts`) a style draws with, and whether its letters are
    /// to be thickened and slanted.
    pub fn face(&self, bold: bool, italic: bool) -> (usize, bool, bool) {
        self.faces[Faces::index(bold, italic)]
    }

    /// NewQ's own fonts: bold and italic made up.
    pub fn own() -> Faces {
        Faces {
            fonts: bundled().to_vec(),
            faces: [
                (0, false, false),
                (0, true, false),
                (0, false, true),
                (0, true, true),
            ],
            bundled_from: 0,
            fell_back: None,
        }
    }

    /// The faces of `lib` for `font`, the styles in `used` only (by
    /// `index`; the regular one always, for the line heights): another
    /// style's face isn't read, and stands in as the regular one.
    fn from(
        lib: &Library,
        family: Option<&str>,
        font: &TextFont,
        used: [bool; 4],
    ) -> Option<Faces> {
        let base = font.weight();
        let mut fonts = Vec::new();
        let mut faces = [(0, false, false); 4];
        for (i, (bold, italic)) in [(false, false), (true, false), (false, true), (true, true)]
            .into_iter()
            .enumerate()
        {
            if i > 0 && !used[i] {
                continue;
            }
            let weight = if bold { bolder(base) } else { base };
            let f = lib.face(family, weight, italic)?;
            faces[i] = (fonts.len(), f.fake_bold, f.fake_italic);
            fonts.push(f.font);
        }
        let bundled_from = fonts.len();
        fonts.extend_from_slice(bundled());
        Some(Faces {
            fonts,
            faces,
            bundled_from,
            fell_back: None,
        })
    }
}

/// The faces for `font`, from the font file `file` (a path on this computer,
/// reached through `local_path`) when the cue has one, else from this
/// computer's fonts; NewQ's own when it names neither, or what it names
/// can't be found (then `fell_back` says why).
///
/// `used` says which styles (by `Faces::index`) the cue's letters are in:
/// only those faces are read.
pub fn faces_for(font: &TextFont, file: Option<&Path>, used: [bool; 4]) -> Faces {
    let family = Some(font.family.as_str()).filter(|f| !f.is_empty());
    if let Some(path) = file {
        let why = match self::file(path) {
            Some(lib) => match Faces::from(&lib, family, font, used) {
                Some(f) => return f,
                None => format!(
                    "the font file {} has no \"{}\"",
                    file_name(path),
                    family.unwrap_or_default()
                ),
            },
            None => format!("the font file {} can't be read", file_name(path)),
        };
        return Faces {
            fell_back: Some(why),
            ..Faces::own()
        };
    }
    let Some(family) = family else {
        return own_with_weight(font);
    };
    match Faces::from(system(), Some(family), font, used) {
        Some(f) => f,
        None => Faces {
            fell_back: Some(format!("\"{family}\" isn't on this computer")),
            ..Faces::own()
        },
    }
}

/// NewQ's own font: a weight chosen over regular is drawn bold.
fn own_with_weight(font: &TextFont) -> Faces {
    let mut f = Faces::own();
    if font.weight() >= BOLD {
        f.faces[0].1 = true;
        f.faces[2].1 = true;
    }
    f
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// Whether the font a cue names (`font`, with no file) is missing from this
/// computer: Some(family) if so. None also while the fonts are being looked for.
pub fn missing_family(font: &TextFont) -> Option<&str> {
    if font.family.is_empty() {
        return None;
    }
    let lib = system_if_ready()?;
    (!lib.has_family(&font.family)).then_some(font.family.as_str())
}

/// The weight a face is shown with when none is chosen.
pub const PLAIN: Style = Style {
    weight: REGULAR,
    italic: false,
};

/// Font files: the endings NewQ reads.
pub const EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Whether `path` is a font file (by its ending).
pub fn is_font_file(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Every style used.
    const ALL: [bool; 4] = [true; 4];

    /// A font collection (.ttc) of two faces, both Hack's (two table
    /// directories over the same tables): a file with several faces.
    fn hack_collection(dir: &Path) -> PathBuf {
        let one = std::fs::read(hack_file(dir)).unwrap();
        // The header: "ttcf", version 1.0, two fonts, each at offset 20.
        let head = 20u32;
        let mut ttc = b"ttcf".to_vec();
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&2u32.to_be_bytes());
        ttc.extend_from_slice(&head.to_be_bytes());
        ttc.extend_from_slice(&head.to_be_bytes());
        // The font after it, its tables' offsets moved on by the header.
        let mut font = one.clone();
        let tables = u16::from_be_bytes([one[4], one[5]]) as usize;
        for t in 0..tables {
            let at = 12 + t * 16 + 8;
            let off = u32::from_be_bytes(one[at..at + 4].try_into().unwrap());
            font[at..at + 4].copy_from_slice(&(off + head).to_be_bytes());
        }
        ttc.extend_from_slice(&font);
        let p = dir.join("Hacks.ttc");
        std::fs::write(&p, ttc).unwrap();
        p
    }

    #[test]
    fn a_collections_faces_share_one_copy_of_the_file() {
        let dir = test_dir("collection");
        let p = hack_collection(&dir);
        let lib = file(&p).expect("read");
        let ids: Vec<fontdb::ID> = lib.db.faces().map(|f| f.id).collect();
        assert_eq!(ids.len(), 2, "two faces");
        let a = lib.load(ids[0]).expect("the first face");
        let b = lib.load(ids[1]).expect("the second face");
        assert_eq!(
            a.font_data().as_ptr(),
            b.font_data().as_ptr(),
            "made over the same bytes"
        );
        // And over the database's own copy, the file read just the once.
        let (fontdb::Source::Binary(held), _) = lib.db.face_source(ids[0]).unwrap() else {
            panic!("held in memory")
        };
        assert_eq!((*held).as_ref().as_ptr(), a.font_data().as_ptr());
        // Each draws (the second face's tables found through its directory).
        assert!(a.glyph_id('A').0 > 0 && b.glyph_id('A').0 > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_search_for_the_fonts_that_dies_is_remembered_as_none_found() {
        static SLOT: OnceLock<Library> = OnceLock::new();
        static BUSY: AtomicBool = AtomicBool::new(false);
        fn dies() -> &'static Library {
            found_in(&SLOT, || panic!("a font that breaks the search"))
        }
        warm_into(&SLOT, &BUSY, dies);
        let t0 = std::time::Instant::now();
        while SLOT.get().is_none() {
            assert!(t0.elapsed().as_secs() < 10, "never given up");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Done looking (no families), and not looked for again.
        assert!(SLOT.get().unwrap().families().is_empty());
        warm_into(&SLOT, &BUSY, dies);
    }

    #[test]
    fn font_files_nothing_uses_are_let_go_and_unchanged_ones_looked_at_less() {
        // (A map of its own: the shared cache is other tests' too.)
        let mut files: HashMap<PathBuf, Read> = HashMap::new();
        let now = std::time::Instant::now();
        let p = PathBuf::from("/fonts/A.ttf");
        files.insert(
            p.clone(),
            Read {
                key: (p.clone(), 1, None),
                lib: None,
                used: now,
            },
        );
        trim_files(&mut files, now);
        assert!(files.contains_key(&p), "just used");
        trim_files(
            &mut files,
            now + UNUSED_FOR + std::time::Duration::from_secs(1),
        );
        assert!(!files.contains_key(&p), "let go");
        // Looked at less often while it stays the same; soon after a change.
        let s = std::time::Duration::from_secs;
        assert_eq!(next_look(LOOK_EVERY, true), s(4));
        assert_eq!(next_look(s(20), true), LOOK_MOST);
        assert_eq!(next_look(LOOK_MOST, false), LOOK_EVERY);
    }

    #[test]
    fn a_font_file_out_of_reach_goes_on_being_drawn_with() {
        let dir = test_dir("unreachable");
        let p = hack_file(&dir);
        let lib = file(&p).expect("read");
        std::fs::remove_file(&p).unwrap();
        let still = file(&p).expect("what was read of it");
        assert!(Arc::ptr_eq(&lib, &still));
        // Never read: nothing.
        assert!(file(&dir.join("never.ttf")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Calls `look_with` until `done`, for at most 10 s.
    fn look_until(
        map: &'static Mutex<HashMap<PathBuf, Seen>>,
        p: &Path,
        read: fn(&Path) -> Option<Arc<Library>>,
        mut done: impl FnMut(&Looked) -> bool,
    ) {
        let t0 = std::time::Instant::now();
        while !done(&look_with(map, p, read)) {
            assert!(t0.elapsed().as_secs() < 10, "never");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn a_font_file_whose_reading_panics_is_read_once_and_unreadable() {
        static MAP: OnceLock<Mutex<HashMap<PathBuf, Seen>>> = OnceLock::new();
        static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let map = MAP.get_or_init(Default::default);
        fn panics(_: &Path) -> Option<Arc<Library>> {
            READS.fetch_add(1, Ordering::SeqCst);
            panic!("a font that breaks the reader")
        }
        let p = Path::new("/show/fonts/Broken.ttf");
        look_until(map, p, panics, |l| matches!(l, Looked::Unreadable));
        for _ in 0..50 {
            assert!(matches!(look_with(map, p, panics), Looked::Unreadable));
        }
        assert_eq!(READS.load(Ordering::SeqCst), 1, "read once");
        let every = map.lock().unwrap().get(p).unwrap().every;
        assert!(every > LOOK_EVERY, "looked at later: {every:?}");
    }

    #[test]
    fn a_font_file_not_readable_yet_is_looked_at_again_soon() {
        static MAP: OnceLock<Mutex<HashMap<PathBuf, Seen>>> = OnceLock::new();
        let map = MAP.get_or_init(Default::default);
        let every = |p: &Path| map.lock().unwrap().get(p).unwrap().every;
        let wait_idle = |p: &Path| {
            let t0 = std::time::Instant::now();
            while map.lock().unwrap().get(p).is_some_and(|s| s.busy) {
                assert!(t0.elapsed().as_secs() < 10);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        // Unreadable (still arriving): looked at every 2 s, however often.
        fn none(_: &Path) -> Option<Arc<Library>> {
            None
        }
        let p = Path::new("/show/fonts/Arriving.ttf");
        look_until(map, p, none, |l| matches!(l, Looked::Unreadable));
        wait_idle(p);
        for _ in 0..3 {
            map.lock().unwrap().get_mut(p).unwrap().found = None;
            look_until(map, p, none, |l| matches!(l, Looked::Unreadable));
            wait_idle(p);
        }
        assert_eq!(every(p), LOOK_EVERY);
        // Later and later only when the same readable fonts are found again.
        let lib = Arc::new(Library::new(fontdb::Database::new()));
        let other = Arc::new(Library::new(fontdb::Database::new()));
        assert!(same_fonts(&Some(Some(lib.clone())), &Some(lib.clone())));
        assert!(!same_fonts(&Some(Some(lib.clone())), &Some(other)));
        assert!(!same_fonts(&Some(None), &None), "unreadable: soon again");
        assert!(!same_fonts(&None, &Some(lib.clone())));
        assert!(!same_fonts(&Some(Some(lib)), &None));
    }

    #[test]
    fn only_the_styles_a_cue_uses_are_read() {
        let dir = test_dir("used");
        let p = hack_file(&dir);
        // Regular only: one face, then the bundled fonts.
        let f = faces_for(&TextFont::default(), Some(&p), [true, false, false, false]);
        assert_eq!(f.bundled_from, 1);
        // Regular and bold italic: two.
        let f = faces_for(&TextFont::default(), Some(&p), [false, false, false, true]);
        assert_eq!(f.bundled_from, 2, "the regular one always");
        assert_eq!(f.face(true, true), (1, true, true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An empty folder of the system's temporary one, for one test.
    pub(crate) fn test_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("newq_fonts_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// egui's monospace font (Hack) written to a file: a font file a show
    /// can add, whatever this computer has installed.
    pub(crate) fn hack_file(dir: &Path) -> PathBuf {
        let defs = egui::FontDefinitions::default();
        let data = defs
            .font_data
            .get("Hack")
            .expect("egui ships Hack")
            .font
            .to_vec();
        let p = dir.join("Hack-Regular.ttf");
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn a_font_file_is_read_once_and_its_family_found() {
        let dir = test_dir("once");
        let p = hack_file(&dir);
        let lib = file(&p).expect("read");
        assert_eq!(lib.families().len(), 1);
        assert_eq!(lib.families()[0].name, "Hack");
        let again = file(&p).unwrap();
        assert!(Arc::ptr_eq(&lib, &again), "read once");
        // Bold and italic are made up: the file has only a regular face.
        let f = faces_for(&TextFont::default(), Some(&p), ALL);
        assert!(f.fell_back.is_none());
        assert_eq!(f.bundled_from, 4);
        assert_eq!(f.face(false, false), (0, false, false));
        assert_eq!(f.face(true, true), (3, true, true));
        // A family the file doesn't have falls back, and says so.
        let other = TextFont {
            family: "Nothing Like It".into(),
            ..TextFont::default()
        };
        let f = faces_for(&other, Some(&p), ALL);
        assert!(f.fell_back.unwrap().contains("Nothing Like It"));
        assert_eq!(f.bundled_from, 0);
    }

    #[test]
    fn a_file_that_isnt_a_font_falls_back() {
        let dir = test_dir("broken");
        let p = dir.join("broken.ttf");
        std::fs::write(&p, b"not a font at all").unwrap();
        let f = faces_for(&TextFont::default(), Some(&p), ALL);
        assert!(f.fell_back.unwrap().contains("can't be read"));
        let gone = dir.join("gone.otf");
        assert!(
            faces_for(&TextFont::default(), Some(&gone), ALL)
                .fell_back
                .is_some()
        );
    }

    #[test]
    fn a_family_this_computer_lacks_falls_back_and_says_so() {
        let font = TextFont {
            family: "No Such Family 7f3a".into(),
            ..TextFont::default()
        };
        let f = faces_for(&font, None, ALL);
        assert_eq!(
            f.fell_back.as_deref(),
            Some("\"No Such Family 7f3a\" isn't on this computer")
        );
        assert_eq!(f.bundled_from, 0);
        // Once the fonts are found, the inspector and the status bar say so too.
        system();
        assert_eq!(missing_family(&font), Some("No Such Family 7f3a"));
        assert_eq!(missing_family(&TextFont::default()), None);
    }

    #[test]
    fn a_face_of_any_weight_is_thickened_only_when_too_light() {
        assert!(fake_bold(400, 700));
        assert!(!fake_bold(700, 700));
        assert!(!fake_bold(400, 400));
        // A file may say any weight: no overflow.
        assert!(!fake_bold(65500, 700));
        assert!(!fake_bold(u16::MAX, u16::MAX));
    }

    #[test]
    fn style_names() {
        assert_eq!(PLAIN.label(), "Regular");
        let s = |weight, italic| Style { weight, italic }.label();
        assert_eq!(s(700, false), "Bold");
        assert_eq!(s(400, true), "Italic");
        assert_eq!(s(300, true), "Light Italic");
        assert!(is_font_file(Path::new("a/B.OTF")));
        assert!(!is_font_file(Path::new("a/b.png")));
    }
}
