//! A picture cue's blend mode and masks (`MediaCue::blend`, `MediaCue::mask`).
//!
//! **Blend mode**: how the cue's picture meets everything under it on its
//! display (`gpu.rs`'s mix pass, `areas/compositor-and-displays.md` "Blend
//! modes and masks"). Worked on the picture as the compositor holds it:
//! display-encoded (sRGB-curved) values, 0 to 1, at 8 and at 16 bits alike
//! (only the HDR present pass makes light of them). Every mode keeps its
//! opacity and fades: the result is `mix(under, mode(cue, under), alpha)`,
//! except Add and Subtract, which add or take away the cue's light times its
//! alpha (`under ± cue · alpha`), so a fade fades the light in or out.
//!
//! **Masks**, in the cue's own frame (they move, scale, turn and crop with
//! the picture, keyframes and fades included): a shape (`MaskShape`:
//! rectangle or ellipse, feathered, inverted) and a mask picture
//! (`MaskPicture`: a still image file's luminance or alpha, stretched over
//! the cue's picture; or another playing cue on the same display, a track
//! matte, which is then not drawn itself). Both may be on together; the
//! cue shows where both let it.
//!
//! A later NewQ's blend mode, shape or mask source is kept as it was written
//! (`Other(Kept)`) and draws here as Normal or as no mask; its unknown
//! fields are kept in each struct's `extra`.

use super::*;

/// How a cue's picture is mixed with what is under it on its display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlendMode {
    /// Over what is under it, as its alpha says.
    #[default]
    Normal,
    /// Its light added to what is under it.
    Add,
    /// Its light taken away from what is under it.
    Subtract,
    /// Darkens by its colour: white leaves what is under it as it was.
    Multiply,
    /// Lightens by its colour: black leaves what is under it as it was.
    Screen,
    /// Multiply in the dark of what is under it, Screen in its light.
    Overlay,
    /// The lighter of the two, channel by channel.
    Lighten,
    /// The darker of the two, channel by channel.
    Darken,
    /// How far apart the two are, channel by channel.
    Difference,
    /// One a newer NewQ wrote, kept as it was written (`show::compat`),
    /// drawn here as `Normal`.
    #[serde(untagged)]
    Other(Kept),
}

impl BlendMode {
    pub const ALL: [BlendMode; 9] = [
        BlendMode::Normal,
        BlendMode::Add,
        BlendMode::Subtract,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::Lighten,
        BlendMode::Darken,
        BlendMode::Difference,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BlendMode::Normal => "Normal",
            BlendMode::Add => "Add",
            BlendMode::Subtract => "Subtract",
            BlendMode::Multiply => "Multiply",
            BlendMode::Screen => "Screen",
            BlendMode::Overlay => "Overlay",
            BlendMode::Lighten => "Lighten",
            BlendMode::Darken => "Darken",
            BlendMode::Difference => "Difference",
            BlendMode::Other(_) => "A newer NewQ's (drawn as Normal)",
        }
    }

    /// What it does, said on hover.
    pub fn words(self) -> &'static str {
        match self {
            BlendMode::Normal => "Over what is under it, as its opacity says.",
            BlendMode::Add => {
                "Its light added to what is under it: black adds nothing. For flares, \
                 sparks and light on black."
            }
            BlendMode::Subtract => "Its light taken away from what is under it.",
            BlendMode::Multiply => {
                "Darkens what is under it by its colour: white leaves it as it was. For \
                 shadows and gobos."
            }
            BlendMode::Screen => {
                "Lightens what is under it by its colour: black leaves it as it was. \
                 Like two projectors on one screen."
            }
            BlendMode::Overlay => "Multiply in the dark of what is under it, Screen in its light.",
            BlendMode::Lighten => "The lighter of the two, colour by colour.",
            BlendMode::Darken => "The darker of the two, colour by colour.",
            BlendMode::Difference => "How far apart the two are: the same colour makes black.",
            BlendMode::Other(_) => "A blend mode from a newer NewQ: drawn here as Normal, kept.",
        }
    }

    /// How it is drawn here: itself, or `Normal` for one this NewQ doesn't
    /// know.
    pub fn here(self) -> BlendMode {
        match self {
            BlendMode::Other(_) => BlendMode::Normal,
            known => known,
        }
    }

    /// Unwritten: only `Normal` itself (a newer NewQ's is kept).
    pub fn is_normal(&self) -> bool {
        *self == BlendMode::Normal
    }

    /// The number the compositor's shader knows it by (`gpu.rs`, `MIX`); 0
    /// for Normal (and a newer NewQ's).
    pub fn code(self) -> u32 {
        match self.here() {
            BlendMode::Normal | BlendMode::Other(_) => 0,
            BlendMode::Add => 1,
            BlendMode::Subtract => 2,
            BlendMode::Multiply => 3,
            BlendMode::Screen => 4,
            BlendMode::Overlay => 5,
            BlendMode::Lighten => 6,
            BlendMode::Darken => 7,
            BlendMode::Difference => 8,
        }
    }
}

/// A cue's masks. Empty (unwritten) for a cue without.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CueMask {
    /// A rectangle or ellipse in the cue's own frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<MaskShape>,
    /// A picture whose light (or alpha) masks the cue: a file, or another
    /// cue playing on the same display.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<MaskPicture>,
    /// What a newer NewQ wrote here that this one doesn't know: kept.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    /// A mask written in a way this NewQ can't read at all: masks nothing
    /// here, and is written back as it was read (until the cue is given a
    /// mask here, which takes its place).
    #[serde(skip)]
    pub unread: Option<Kept>,
}

/// `MediaCue::mask` as read: one that can't be read is kept whole
/// (`CueMask::unread`), never dropped.
pub fn read_mask_field<'de, D: serde::Deserializer<'de>>(d: D) -> Result<CueMask, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(CueMask::deserialize(&v).unwrap_or_else(|e| {
        log::warn!("show: a mask {v} isn't known to this NewQ ({e}); it is kept, masking nothing");
        CueMask {
            unread: Some(Kept::new(v)),
            ..Default::default()
        }
    }))
}

/// `MediaCue::mask` as written: one kept unread goes back as it was read.
pub fn write_mask_field<S: serde::Serializer>(m: &CueMask, s: S) -> Result<S::Ok, S::Error> {
    match m.unread {
        Some(k) if m.shape.is_none() && m.picture.is_none() && m.extra.is_empty() => k.serialize(s),
        _ => m.serialize(s),
    }
}

impl CueMask {
    pub fn is_empty(&self) -> bool {
        self.shape.is_none()
            && self.picture.is_none()
            && self.extra.is_empty()
            && self.unread.is_none()
    }

    /// The mask file it names, if it is a file's.
    pub fn file(&self) -> Option<&PathBuf> {
        match &self.picture.as_ref()?.from {
            MaskFrom::File(f) if !f.as_os_str().is_empty() => Some(f),
            _ => None,
        }
    }

    pub fn file_mut(&mut self) -> Option<&mut PathBuf> {
        match &mut self.picture.as_mut()?.from {
            MaskFrom::File(f) => Some(f),
            _ => None,
        }
    }

    /// The cue it takes as its track matte, if any.
    pub fn matte_cue(&self) -> Option<CueId> {
        match self.picture.as_ref()?.from {
            MaskFrom::Cue(id) => Some(id),
            _ => None,
        }
    }

    /// Whether anything here masks the picture (one of a newer NewQ's
    /// kinds masks nothing here).
    #[cfg(test)]
    pub fn masks(&self) -> bool {
        self.shape.as_ref().is_some_and(MaskShape::draws)
            || self.picture.as_ref().is_some_and(MaskPicture::draws)
    }
}

/// The shapes a shape mask can be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MaskKind {
    Rectangle,
    #[default]
    Ellipse,
    /// One a newer NewQ wrote, kept: masks nothing here.
    #[serde(untagged)]
    Other(Kept),
}

impl MaskKind {
    pub const ALL: [MaskKind; 2] = [MaskKind::Rectangle, MaskKind::Ellipse];

    pub fn label(self) -> &'static str {
        match self {
            MaskKind::Rectangle => "Rectangle",
            MaskKind::Ellipse => "Ellipse",
            MaskKind::Other(_) => "A newer NewQ's (no mask here)",
        }
    }

    /// The compositor's number for it (`gpu.rs`): 0 none.
    pub fn code(self) -> u32 {
        match self {
            MaskKind::Rectangle => 1,
            MaskKind::Ellipse => 2,
            MaskKind::Other(_) => 0,
        }
    }
}

/// A rectangle or ellipse the cue shows through, in its own frame: where
/// the picture moves, scales, turns or is cropped, the mask goes with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaskShape {
    pub kind: MaskKind,
    /// Its middle, from the picture's middle, as a share of the picture's
    /// width and height (right and down positive), as a cue's position is.
    pub x: f32,
    pub y: f32,
    /// Its size, as a share of the picture's width and height.
    pub width: f32,
    pub height: f32,
    /// The soft edge, as a share of the picture's shorter side: as wide
    /// across as down, half inside the shape's edge and half outside.
    pub feather: f32,
    /// The picture shows outside the shape, not inside.
    #[serde(skip_serializing_if = "is_false")]
    pub invert: bool,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for MaskShape {
    fn default() -> Self {
        MaskShape {
            kind: MaskKind::Ellipse,
            x: 0.0,
            y: 0.0,
            width: 0.8,
            height: 0.8,
            feather: 0.05,
            invert: false,
            extra: Default::default(),
        }
    }
}

/// The most a mask's position may be from the middle, either way.
pub const MASK_MOST_OFF: f32 = 2.0;
/// The largest a mask may be, as a share of the picture.
pub const MASK_MOST_SIZE: f32 = 4.0;
/// The widest soft edge, as a share of the picture's shorter side.
pub const MASK_MOST_FEATHER: f32 = 1.0;

impl MaskShape {
    /// Whether this NewQ draws it (one of a newer NewQ's shapes is kept
    /// and draws nothing).
    pub fn draws(&self) -> bool {
        !matches!(self.kind, MaskKind::Other(_))
    }

    /// Its numbers made safe to draw, whatever the file said: finite and
    /// within the editor's ranges (a size of 0 hides the picture, or shows
    /// all of it inverted).
    pub fn safe(&self) -> [f32; 5] {
        let sane = |v: f32, lo: f32, hi: f32, or: f32| {
            if v.is_finite() { v.max(lo).min(hi) } else { or }
        };
        [
            sane(self.x, -MASK_MOST_OFF, MASK_MOST_OFF, 0.0),
            sane(self.y, -MASK_MOST_OFF, MASK_MOST_OFF, 0.0),
            sane(self.width, 0.0, MASK_MOST_SIZE, 1.0),
            sane(self.height, 0.0, MASK_MOST_SIZE, 1.0),
            sane(self.feather, 0.0, MASK_MOST_FEATHER, 0.0),
        ]
    }
}

/// Where a mask picture comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MaskFrom {
    /// A still image file (PNG or JPEG), stretched over the cue's picture:
    /// show media like any cue's file (it travels to the other computers
    /// of a show network, the Media manager finds and copies it).
    File(PathBuf),
    /// Another cue playing on the same display: its picture, where it is
    /// drawn, masks this one, and is not drawn itself (a track matte).
    Cue(CueId),
    /// One a newer NewQ wrote, kept: masks nothing here.
    #[serde(untagged)]
    Other(Kept),
}

/// What of a mask picture masks: its light or its alpha.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MaskChannel {
    /// White shows the cue, black hides it.
    #[default]
    Luma,
    /// Opaque shows the cue, see-through hides it.
    Alpha,
    /// One a newer NewQ wrote, kept: read as `Luma` here.
    #[serde(untagged)]
    Other(Kept),
}

impl MaskChannel {
    pub const ALL: [MaskChannel; 2] = [MaskChannel::Luma, MaskChannel::Alpha];

    pub fn label(self) -> &'static str {
        match self {
            MaskChannel::Luma => "Light (white shows)",
            MaskChannel::Alpha => "Alpha (opaque shows)",
            MaskChannel::Other(_) => "A newer NewQ's (light here)",
        }
    }

    pub fn is_luma(&self) -> bool {
        *self == MaskChannel::Luma
    }
}

/// A picture whose light or alpha masks the cue.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskPicture {
    pub from: MaskFrom,
    #[serde(default, skip_serializing_if = "MaskChannel::is_luma")]
    pub channel: MaskChannel,
    /// The cue shows where the mask is dark (or see-through).
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl MaskPicture {
    pub fn file(path: PathBuf) -> MaskPicture {
        MaskPicture {
            from: MaskFrom::File(path),
            channel: MaskChannel::Luma,
            invert: false,
            extra: Default::default(),
        }
    }

    pub fn cue(id: CueId) -> MaskPicture {
        MaskPicture {
            from: MaskFrom::Cue(id),
            ..MaskPicture::file(PathBuf::new())
        }
    }

    /// Whether this NewQ draws it: a file named, or a cue (a newer NewQ's
    /// source is kept and masks nothing here).
    pub fn draws(&self) -> bool {
        match &self.from {
            MaskFrom::File(f) => !f.as_os_str().is_empty(),
            MaskFrom::Cue(_) => true,
            MaskFrom::Other(_) => false,
        }
    }
}

impl Show {
    /// The cues' mask files, each once, in the cues' order: the show's files
    /// as a cue's are (the manifest, the Media manager).
    pub fn mask_paths(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for f in self.cues.iter().filter_map(|c| c.kind.media()?.mask.file()) {
            if !out.contains(f) {
                out.push(f.clone());
            }
        }
        out
    }

    /// Every cue's and template's mask file, to be pointed elsewhere (made
    /// relative or absolute, relinked).
    pub fn mask_paths_mut(&mut self) -> impl Iterator<Item = &mut PathBuf> {
        self.cues
            .iter_mut()
            .chain(self.templates.iter_mut())
            .filter_map(|c| c.kind.media_mut()?.mask.file_mut())
            .filter(|f| !f.as_os_str().is_empty())
    }

    /// The templates' mask files that no cue uses, each once.
    pub fn template_mask_paths(&self) -> Vec<PathBuf> {
        let cues = self.mask_paths();
        let mut out: Vec<PathBuf> = Vec::new();
        for f in self
            .templates
            .iter()
            .filter_map(|c| c.kind.media()?.mask.file())
        {
            if !cues.contains(f) && !out.contains(f) {
                out.push(f.clone());
            }
        }
        out
    }
}

/// Whether `cue` taking `target` as its track matte closes a ring: walking
/// from `target` along each cue's matte (`next`) comes back to `cue`. A cue
/// can't be its own matte either. The one walk every check uses (the
/// engine's layers, GO, the chooser, a paste).
pub fn would_cycle_by(next: impl Fn(CueId) -> Option<CueId>, cue: CueId, target: CueId) -> bool {
    let mut at = target;
    let mut steps = 0usize;
    loop {
        if at == cue {
            return true;
        }
        // (A ring that doesn't hold `cue` is no ring of its: a long chain
        // is cut off, it can't hold more cues than a show has.)
        steps += 1;
        if steps > 100_000 {
            return false;
        }
        match next(at) {
            Some(n) => at = n,
            None => return false,
        }
    }
}

impl Show {
    /// `would_cycle_by` over the show's cues.
    pub fn matte_would_cycle(&self, cue: CueId, target: CueId) -> bool {
        would_cycle_by(
            |c| self.cue(c)?.kind.media()?.mask.matte_cue(),
            cue,
            target,
        )
    }
}
