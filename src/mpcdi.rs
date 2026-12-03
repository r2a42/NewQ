//! MPCDI files (VESA's Multiple Projection Common Data Interchange, version
//! 2, which VIOSO, Scalable and other camera line-up systems write): a
//! projector's warp and blend made by someone else's calibration, used by a
//! display in place of its own corner pin, mesh and edge blend
//! (`.claude/notes/gaps-plan.md`, "Projection rules").
//!
//! A `.mpcdi` file is a zip: `mpcdi.xml` says the profile and lays out the
//! `display`'s `buffer`s and their `region`s (one region per projector), and
//! a `fileset` per region names its files in the zip: a `geometryWarpFile`
//! (a PFM picture of floats), an `alphaMap` (a PNG: the blend) and, if the
//! calibration measured it, a `betaMap` (a PNG: the black level).
//!
//! **What this reader assumes, and where from.** The specification itself
//! was not read (it isn't freely published). What was confirmed, on 3 Dec
//! 2026: Dataton's WATCHOUT manual (docs.dataton.com, "MPCDI") reads the
//! geometry warp as "a 2D forward UV map" (VESA section 3.6.2), alpha and
//! beta maps as 1- or 3-channel PNGs of 8 or 16 bits, `gammaEmbedded` on
//! the alpha map applied at import, a region becoming one display of its
//! `xResolution` × `yResolution`, warp grids coarser than the projector
//! (level 1, up to 32 × 32) or one per pixel (level 2), and only the 2D
//! profile. Gaia Sky's manual (gaia.ari.uni-heidelberg.de, "Mesh warping")
//! says the PFM's pixels hold the UV place in R and G, in 0..1, "the same as
//! MPCDI v2.0 section 3.6.2". Christie's notes (github.com/ChristieDigital/
//! mpcdi) show the region's `x`, `y`, `xsize`, `ysize` attributes and the
//! shader-lamp profile's frustum (degrees; positive angles right and up)
//! and `coordinateFrame` (unit vectors). Not confirmed, and chosen here (each
//! a one-line change, said again in the area notes):
//! - The PFM is standard PFM: rows from the bottom up, a negative scale for
//!   little-endian. Its samples lie on a grid from corner to corner of the
//!   projector's picture (sample `i` of `w` at `i / (w - 1)`).
//! - A warp value's `(0, 0)` is the content's top-left, y down (as the
//!   compositor's uv). A value that isn't a number, or is outside the
//!   content (beyond `EDGE` of it), shows nothing there.
//! - A 2D value is a place in the buffer (all the regions' content);
//!   `region.x/y/xsize/ysize` is where the region's part of it is.
//! - An alpha map without `gammaEmbedded` is linear light (gamma 1).
//! - The picture is drawn as `in · alpha · (1 - beta) + beta` (as the
//!   review of 0.30 read the spec's blending), with both maps in the alpha
//!   map's gamma space: each turned into the projector's signal as
//!   `map^(gammaEmbedded / gamma)`. Not yet checked against a real VIOSO or
//!   Scalable file: a beta map written as a plain signal floor would be
//!   drawn brighter than meant.
//! - A part named in `mpcdi.xml` is found in the zip in any case
//!   (`R1_Warp.PFM` for `r1_warp.pfm`) when no part has its exact name.
//! - The 3D profiles (`3d`, `a3`, `sl`) hold 3D places in the PFM. They are
//!   seen from the region's frustum, in its `coordinateFrame` (x right along
//!   `pitch`, y up along `yaw`, forward along `roll`; the frustum's yaw,
//!   pitch and roll turn the view), each place's angles to the right and up
//!   then placed between the frustum's left and right, and up and down
//!   angles. A region with no frustum can't be used, and says so.
//!
//! The file is read (`read_regions`) on a thread through `locate` (on a show
//! network's computer only whole, checked copies: R20), and each display's
//! picture of it baked (`bake`) into a `mapped::CpuMap` at its window's size
//! on another; `mpcdi_live.rs` keeps them. The show keeps only a reference
//! (`show::MpcdiRef`).

use crate::mapped::CpuMap;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// The largest side of a picture in a file (a warp, alpha or beta map).
pub const MAX_SIDE: u32 = 16384;
/// The most pixels of one picture in a file.
pub const MAX_PIXELS: u64 = 40_000_000;
/// The most read of one file in the zip (a per-pixel 4K warp is ~100 MB).
const MAX_PART: u64 = 512 << 20;
/// The most read of `mpcdi.xml`.
const MAX_XML: u64 = 8 << 20;
/// How far outside the content (as a share of it) a warp value may be and
/// still show the content's edge.
const EDGE: f32 = 0.001;

/// The profile a file was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// "2d": flat media on a flat or curved screen, a 2D warp.
    TwoD,
    /// "3d": 3D simulation.
    ThreeD,
    /// "a3": advanced 3D.
    Advanced3d,
    /// "sl": shader lamps.
    ShaderLamp,
}

impl Profile {
    fn parse(s: &str) -> Option<Profile> {
        match s.trim().to_ascii_lowercase().as_str() {
            "2d" => Some(Profile::TwoD),
            "3d" => Some(Profile::ThreeD),
            "a3" => Some(Profile::Advanced3d),
            "sl" => Some(Profile::ShaderLamp),
            _ => None,
        }
    }

    /// Its name in the file.
    pub fn code(self) -> &'static str {
        match self {
            Profile::TwoD => "2d",
            Profile::ThreeD => "3d",
            Profile::Advanced3d => "a3",
            Profile::ShaderLamp => "sl",
        }
    }

    /// In words, for the display's row.
    pub fn words(self) -> &'static str {
        match self {
            Profile::TwoD => "2D",
            Profile::ThreeD => "3D",
            Profile::Advanced3d => "advanced 3D",
            Profile::ShaderLamp => "shader lamp",
        }
    }

    /// Whether its warp holds 3D places (seen through the region's frustum).
    pub fn is_3d(self) -> bool {
        self != Profile::TwoD
    }
}

/// Where a region looks from, for the 3D profiles (degrees).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub left: f32,
    pub right: f32,
    pub up: f32,
    pub down: f32,
}

/// A region's coordinate frame: its origin and three unit vectors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub pos: [f32; 3],
    /// The yaw axis (up).
    pub yaw: [f32; 3],
    /// The pitch axis (right).
    pub pitch: [f32; 3],
    /// The roll axis (forward).
    pub roll: [f32; 3],
}

impl Default for Frame {
    fn default() -> Self {
        Frame {
            pos: [0.0; 3],
            yaw: [0.0, 1.0, 0.0],
            pitch: [1.0, 0.0, 0.0],
            roll: [0.0, 0.0, 1.0],
        }
    }
}

/// One region of a buffer: one projector.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    /// The buffer it is in.
    pub buffer: String,
    pub id: String,
    /// The projector's pixels.
    pub resolution: (u32, u32),
    /// Where its part of the buffer is: x, y, width, height (0..1).
    pub rect: [f32; 4],
    pub frustum: Option<Frustum>,
    pub frame: Option<Frame>,
}

impl Region {
    /// "buffer ▸ region" (or the region alone in a file of one buffer).
    pub fn label(&self, one_buffer: bool) -> String {
        if one_buffer || self.buffer.is_empty() {
            self.id.clone()
        } else {
            format!("{} ▸ {}", self.buffer, self.id)
        }
    }
}

/// The files a region's fileset names in the zip.
#[derive(Clone, Debug, Default, PartialEq)]
struct FileSet {
    warp: Option<String>,
    alpha: Option<String>,
    /// The alpha map's `gammaEmbedded` (1 when not said).
    alpha_gamma: f32,
    beta: Option<String>,
}

/// What `mpcdi.xml` says.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub profile: Profile,
    /// The `version` attribute.
    pub version: String,
    pub regions: Vec<Region>,
    files: BTreeMap<String, FileSet>,
}

impl Layout {
    pub fn region(&self, id: &str) -> Option<&Region> {
        self.regions.iter().find(|r| r.id == id)
    }

    /// Whether all its regions are in one buffer (then they are named alone).
    pub fn one_buffer(&self) -> bool {
        self.regions.windows(2).all(|w| w[0].buffer == w[1].buffer)
    }
}

/// A picture of `T`s, row by row from the top-left.
#[derive(Clone, Debug, PartialEq)]
pub struct Grid<T> {
    pub size: (u32, u32),
    pub data: Vec<T>,
}

impl<T: Copy> Grid<T> {
    fn at(&self, x: u32, y: u32) -> T {
        self.data[(y * self.size.0 + x) as usize]
    }
}

/// One region as read: where each projector pixel looks, its blend and its
/// black level.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionMaps {
    pub profile: Profile,
    pub region: Region,
    /// The warp: per sample, the place in the buffer (0..1, y down), NaN
    /// where nothing is shown.
    pub warp: Grid<[f32; 2]>,
    /// The blend as stored (0..1), if the file has one.
    pub alpha: Option<Grid<f32>>,
    /// The gamma the stored blend has embedded (1: linear light).
    pub alpha_gamma: f32,
    /// The black level (0..1 signal), if the file has one.
    pub beta: Option<Grid<f32>>,
}

/// The attribute `name` of `n`, ignoring case (files differ: `xSize`,
/// `xsize`, `Xresolution`, `xResolution`).
fn attr<'a>(n: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.attributes()
        .find(|a| a.name().eq_ignore_ascii_case(name))
        .map(|a| a.value())
}

/// The child element `name` of `n`, ignoring case.
fn child<'a>(n: roxmltree::Node<'a, 'a>, name: &str) -> Option<roxmltree::Node<'a, 'a>> {
    n.children()
        .find(|c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case(name))
}

fn children<'a>(
    n: roxmltree::Node<'a, 'a>,
    name: &'a str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'a>> + 'a {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case(name))
}

/// A number from an attribute or an element's text: finite, or None.
fn number(s: Option<&str>) -> Option<f32> {
    s?.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

fn text_of(n: Option<roxmltree::Node>) -> Option<String> {
    n.and_then(|n| n.text())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// What `mpcdi.xml`'s `text` says, or why it can't be used.
pub fn parse_layout(text: &str) -> Result<Layout, String> {
    let doc = roxmltree::Document::parse(text)
        .map_err(|e| format!("its description (mpcdi.xml) can't be read: {e}"))?;
    let root = doc.root_element();
    if !root.tag_name().name().eq_ignore_ascii_case("MPCDI") {
        return Err("its description (mpcdi.xml) isn't an MPCDI one".into());
    }
    let version = attr(root, "version").unwrap_or("").trim().to_string();
    let major = version.split('.').next().unwrap_or("");
    if !version.is_empty() && major != "1" && major != "2" {
        return Err(format!(
            "it is MPCDI version {version}, which this NewQ doesn't read (1 and 2 it does)"
        ));
    }
    let profile = match attr(root, "profile") {
        Some(p) => Profile::parse(p).ok_or_else(|| {
            format!("its profile \"{p}\" isn't one of MPCDI's (2d, 3d, a3 or sl)")
        })?,
        None => return Err("it doesn't say its profile (2d, 3d, a3 or sl)".into()),
    };
    let mut regions = Vec::new();
    let display = child(root, "display").ok_or("it has no display in it")?;
    for buffer in children(display, "buffer") {
        let buffer_id = attr(buffer, "id").unwrap_or("").to_string();
        for r in children(buffer, "region") {
            let id = attr(r, "id")
                .filter(|s| !s.trim().is_empty())
                .ok_or("one of its regions has no id")?
                .to_string();
            let px = |name: &str| {
                number(attr(r, name))
                    .filter(|v| *v >= 1.0 && *v <= MAX_SIDE as f32)
                    .map(|v| v as u32)
            };
            let resolution = match (px("xResolution"), px("yResolution")) {
                (Some(w), Some(h)) => (w, h),
                _ => {
                    return Err(format!(
                        "region {id} doesn't say how many pixels its projector has"
                    ));
                }
            };
            let unit = |name: &str, default: f32| number(attr(r, name)).unwrap_or(default);
            let rect = [
                unit("x", 0.0),
                unit("y", 0.0),
                unit("xsize", 1.0),
                unit("ysize", 1.0),
            ];
            let frustum = child(r, "frustum").map(|f| {
                let v = |name: &str| number(text_of(child(f, name)).as_deref()).unwrap_or(0.0);
                Frustum {
                    yaw: v("yaw"),
                    pitch: v("pitch"),
                    roll: v("roll"),
                    left: v("leftAngle"),
                    right: v("rightAngle"),
                    up: v("upAngle"),
                    down: v("downAngle"),
                }
            });
            let frame = child(r, "coordinateFrame").map(|f| {
                let v =
                    |name: &str, d: f32| number(text_of(child(f, name)).as_deref()).unwrap_or(d);
                let d = Frame::default();
                let three = |p: &str, d: [f32; 3]| {
                    [
                        v(&format!("{p}x"), d[0]),
                        v(&format!("{p}y"), d[1]),
                        v(&format!("{p}z"), d[2]),
                    ]
                };
                Frame {
                    pos: three("pos", d.pos),
                    yaw: three("yaw", d.yaw),
                    pitch: three("pitch", d.pitch),
                    roll: three("roll", d.roll),
                }
            });
            if regions.iter().any(|o: &Region| o.id == id) {
                return Err(format!("it has two regions called {id}"));
            }
            regions.push(Region {
                buffer: buffer_id.clone(),
                id,
                resolution,
                rect,
                frustum,
                frame,
            });
        }
    }
    if regions.is_empty() {
        return Err("it has no regions (projectors) in it".into());
    }
    let mut files = BTreeMap::new();
    if let Some(f) = child(root, "files") {
        for set in children(f, "fileset") {
            let Some(region) = attr(set, "region") else {
                continue;
            };
            let path = |name: &str| text_of(child(set, name).and_then(|n| child(n, "path")));
            files.insert(
                region.to_string(),
                FileSet {
                    warp: path("geometryWarpFile"),
                    alpha: path("alphaMap"),
                    alpha_gamma: child(set, "alphaMap")
                        .and_then(|n| number(text_of(child(n, "gammaEmbedded")).as_deref()))
                        .filter(|g| *g > 0.1 && *g < 10.0)
                        .unwrap_or(1.0),
                    beta: path("betaMap"),
                },
            );
        }
    }
    Ok(Layout {
        profile,
        version,
        regions,
        files,
    })
}

/// A file inside the zip, read whole (within `limit`).
fn part(
    zip: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let name = name.trim_start_matches("./").replace('\\', "/");
    let entry = zip
        .by_name(&name)
        .map_err(|_| format!("{name} is named in it but isn't in it"))?;
    // The sizes in a zip are only claims: never more than the limit is read.
    if entry.size() > limit {
        return Err(format!(
            "{name} in it is too big ({} MB)",
            entry.size() >> 20
        ));
    }
    let mut out = Vec::new();
    entry
        .take(limit)
        .read_to_end(&mut out)
        .map_err(|e| format!("{name} in it can't be read: {e}"))?;
    Ok(out)
}

fn open(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("it can't be opened: {e}"))?;
    zip::ZipArchive::new(file).map_err(|_| "it isn't an MPCDI file (not a zip)".into())
}

fn layout_of(zip: &mut zip::ZipArchive<std::fs::File>) -> Result<Layout, String> {
    let name = (0..zip.len())
        .filter_map(|i| {
            zip.name_for_index(i)
                .and_then(|n| n.ok())
                .map(|n| n.to_string())
        })
        .find(|n| n.eq_ignore_ascii_case("mpcdi.xml"))
        .ok_or("it has no description (mpcdi.xml) in it")?;
    let bytes = part(zip, &name, MAX_XML)?;
    let text = String::from_utf8_lossy(&bytes);
    parse_layout(&text)
}

/// The layout of the file at `path` (for choosing a region).
pub fn read_layout(path: &Path) -> Result<Layout, String> {
    layout_of(&mut open(path)?)
}

/// The file at `path`: its layout, and each of `ids`' regions read (or why
/// not). The file is opened once.
pub type ReadRegions = (Layout, BTreeMap<String, Result<RegionMaps, String>>);

pub fn read_regions<'a>(
    path: &Path,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<ReadRegions, String> {
    let mut zip = open(path)?;
    let layout = layout_of(&mut zip)?;
    let mut out = BTreeMap::new();
    for id in ids {
        out.insert(id.to_string(), region_maps(&mut zip, &layout, id));
    }
    Ok((layout, out))
}

fn region_maps(
    zip: &mut zip::ZipArchive<std::fs::File>,
    layout: &Layout,
    id: &str,
) -> Result<RegionMaps, String> {
    let region = layout
        .region(id)
        .ok_or_else(|| format!("it has no region {id} (it has {})", region_list(layout)))?
        .clone();
    if layout.profile.is_3d() && region.frustum.is_none() {
        return Err(format!(
            "region {id} is of the {} profile but says nothing of where it looks from \
             (its frustum)",
            layout.profile.words()
        ));
    }
    let files = layout.files.get(id).cloned().unwrap_or_default();
    let warp_name = files
        .warp
        .ok_or_else(|| format!("region {id} has no warp (geometryWarpFile) in it"))?;
    let pfm = parse_pfm(&part(zip, &warp_name, MAX_PART)?)
        .map_err(|e| format!("region {id}'s warp: {e}"))?;
    let warp = places(&pfm, layout.profile, &region);
    let mut picture = |name: &Option<String>, what: &str| -> Result<Option<Grid<f32>>, String> {
        match name {
            None => Ok(None),
            Some(n) => {
                let bytes = part(zip, n, MAX_PART)?;
                decode_png(&bytes)
                    .map(Some)
                    .map_err(|e| format!("region {id}'s {what}: {e}"))
            }
        }
    };
    let alpha = picture(&files.alpha, "blend (alpha map)")?;
    let beta = picture(&files.beta, "black level (beta map)")?;
    Ok(RegionMaps {
        profile: layout.profile,
        region,
        warp,
        alpha,
        alpha_gamma: files.alpha_gamma,
        beta,
    })
}

/// The regions' names, for a sentence.
pub fn region_list(layout: &Layout) -> String {
    let one = layout.one_buffer();
    let names: Vec<String> = layout.regions.iter().map(|r| r.label(one)).collect();
    names.join(", ")
}

/// A PFM picture (`PF`, three floats a pixel, or `Pf`, one), rows from the
/// top. Sizes are checked before anything is made.
pub fn parse_pfm(bytes: &[u8]) -> Result<Grid<[f32; 3]>, String> {
    // Three lines of text: kind, size, scale (negative: little-endian).
    let mut at = 0;
    let mut line = || -> Result<String, String> {
        let mut s = String::new();
        // A size line may be split ("w\nh" in some writers): words are read
        // until the header has what it needs, by the caller.
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        while at < bytes.len() && !bytes[at].is_ascii_whitespace() {
            if s.len() > 32 {
                return Err("it isn't a PFM picture".to_string());
            }
            s.push(bytes[at] as char);
            at += 1;
        }
        Ok(s)
    };
    let kind = line()?;
    let channels = match kind.as_str() {
        "PF" => 3,
        "Pf" => 1,
        _ => return Err("it isn't a PFM picture".into()),
    };
    let w: u32 = line()?.parse().map_err(|_| "its size can't be read")?;
    let h: u32 = line()?.parse().map_err(|_| "its size can't be read")?;
    let scale: f32 = line()?.parse().map_err(|_| "its scale can't be read")?;
    // One whitespace character ends the header.
    at += 1;
    if w < 2 || h < 2 || w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(format!("its size, {w} × {h}, isn't one NewQ takes"));
    }
    if !scale.is_finite() || scale == 0.0 {
        return Err("its scale isn't a number".into());
    }
    let little = scale < 0.0;
    let n = w as usize * h as usize * channels;
    let body = bytes.get(at..).unwrap_or(&[]);
    if body.len() < n * 4 {
        return Err("it is cut short".into());
    }
    let float = |i: usize| {
        let b = [
            body[i * 4],
            body[i * 4 + 1],
            body[i * 4 + 2],
            body[i * 4 + 3],
        ];
        if little {
            f32::from_le_bytes(b)
        } else {
            f32::from_be_bytes(b)
        }
    };
    let mut data = Vec::with_capacity(w as usize * h as usize);
    // Rows are stored from the bottom up.
    for row in (0..h as usize).rev() {
        for x in 0..w as usize {
            let p = (row * w as usize + x) * channels;
            data.push(if channels == 3 {
                [float(p), float(p + 1), float(p + 2)]
            } else {
                [float(p), 0.0, 0.0]
            });
        }
    }
    Ok(Grid { size: (w, h), data })
}

/// A PNG's first channel (grey, or red), 0..1. Its size is checked from the
/// header before it is decoded.
pub fn decode_png(bytes: &[u8]) -> Result<Grid<f32>, String> {
    use image::ImageDecoder;
    let decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("it isn't a PNG picture: {e}"))?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS
    {
        return Err(format!("its size, {w} × {h}, isn't one NewQ takes"));
    }
    let img = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("it can't be decoded: {e}"))?;
    let data: Vec<f32> = match &img {
        image::DynamicImage::ImageLuma8(_)
        | image::DynamicImage::ImageLumaA8(_)
        | image::DynamicImage::ImageRgb8(_)
        | image::DynamicImage::ImageRgba8(_) => {
            let c = img.color().channel_count() as usize;
            img.as_bytes()
                .chunks(c)
                .map(|p| f32::from(p[0]) / 255.0)
                .collect()
        }
        _ => {
            let w16 = img.to_luma16();
            w16.as_raw()
                .iter()
                .map(|v| f32::from(*v) / 65535.0)
                .collect()
        }
    };
    Ok(Grid { size: (w, h), data })
}

/// The warp's samples as places in the buffer (0..1, y down), NaN where
/// nothing is shown: as they are (2D), or the 3D places seen through the
/// region's frustum and placed in its part of the buffer.
fn places(pfm: &Grid<[f32; 3]>, profile: Profile, region: &Region) -> Grid<[f32; 2]> {
    let none = [f32::NAN, f32::NAN];
    let data = pfm
        .data
        .iter()
        .map(|p| {
            if !profile.is_3d() {
                return [p[0], p[1]];
            }
            let (Some(f), frame) = (region.frustum, region.frame.unwrap_or_default()) else {
                return none;
            };
            match seen_from(*p, &f, &frame) {
                Some([u, v]) => [
                    region.rect[0] + u * region.rect[2],
                    region.rect[1] + v * region.rect[3],
                ],
                None => none,
            }
        })
        .collect();
    Grid {
        size: pfm.size,
        data,
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where `p` (a 3D place) is in a frustum's picture (0..1, y down), seen
/// from `frame`'s origin; None behind it, or if not a number.
pub fn seen_from(p: [f32; 3], f: &Frustum, frame: &Frame) -> Option<[f32; 2]> {
    let d = [
        p[0] - frame.pos[0],
        p[1] - frame.pos[1],
        p[2] - frame.pos[2],
    ];
    // In the frame: right, up, forward.
    let local = [dot(d, frame.pitch), dot(d, frame.yaw), dot(d, frame.roll)];
    // Turned back by the frustum's roll, pitch and yaw (it looks yaw right,
    // pitch up, rolled).
    let (sy, cy) = f.yaw.to_radians().sin_cos();
    let (sp, cp) = f.pitch.to_radians().sin_cos();
    let (sr, cr) = f.roll.to_radians().sin_cos();
    // Undo yaw (about up).
    let a = [
        local[0] * cy - local[2] * sy,
        local[1],
        local[0] * sy + local[2] * cy,
    ];
    // Undo pitch (about right).
    let b = [a[0], a[1] * cp - a[2] * sp, a[1] * sp + a[2] * cp];
    // Undo roll (about forward).
    let c = [b[0] * cr + b[1] * sr, -b[0] * sr + b[1] * cr, b[2]];
    // In front only (a NaN is not).
    if c[2].is_nan() || c[2] <= 0.0 {
        return None;
    }
    let right = c[0].atan2(c[2]).to_degrees();
    let up = c[1].atan2(c[2]).to_degrees();
    let (w, h) = (f.right - f.left, f.up - f.down);
    if w.abs() < 1e-6 || h.abs() < 1e-6 {
        return None;
    }
    let out = [(right - f.left) / w, (f.up - up) / h];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// How a display uses a region's places: in its whole picture as the buffer
/// (a display showing part of a wider picture: the buffer is that picture),
/// or its own picture as the region's part of the buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Content {
    Buffer,
    Region,
}

/// Bilinear sample of a grid whose samples lie corner to corner (warp) at
/// `(u, v)` (0..1): None if a sample used isn't a number.
fn warp_at(g: &Grid<[f32; 2]>, u: f32, v: f32) -> Option<[f32; 2]> {
    let (w, h) = g.size;
    let fx = (u * (w - 1) as f32).clamp(0.0, (w - 1) as f32);
    let fy = (v * (h - 1) as f32).clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (fx.floor() as u32, fy.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let (a, b, c, d) = (g.at(x0, y0), g.at(x1, y0), g.at(x0, y1), g.at(x1, y1));
    let mut out = [0.0; 2];
    for k in 0..2 {
        let top = a[k] + (b[k] - a[k]) * tx;
        let bottom = c[k] + (d[k] - c[k]) * tx;
        out[k] = top + (bottom - top) * ty;
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Bilinear sample of a picture (pixel-centred) at `(u, v)` (0..1).
fn picture_at(g: &Grid<f32>, u: f32, v: f32) -> f32 {
    let (w, h) = g.size;
    let fx = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let fy = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (fx.floor() as u32, fy.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let top = g.at(x0, y0) + (g.at(x1, y0) - g.at(x0, y0)) * tx;
    let bottom = g.at(x0, y1) + (g.at(x1, y1) - g.at(x0, y1)) * tx;
    let v = top + (bottom - top) * ty;
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// A region's picture for a display of `size` pixels (its window's): per
/// pixel, the place in the display's content (`content`), the blend as the
/// multiplier of the signal of a projector of `gamma` (in `how.b`), and the
/// black level as a signal the same way (`how.a`, as `255 - beta`). Feed 1
/// is the content.
pub fn bake(maps: &RegionMaps, size: (u32, u32), gamma: f32, content: Content) -> CpuMap {
    let size = (size.0.clamp(1, MAX_SIDE), size.1.clamp(1, MAX_SIDE));
    let mut map = CpuMap::black(size);
    map.feeds = Vec::new();
    let gamma = if gamma.is_finite() {
        gamma.clamp(1.0, 4.0)
    } else {
        2.2
    };
    let exponent = maps.alpha_gamma / gamma;
    let r = maps.region.rect;
    let (rw, rh) = (
        if r[2].abs() > 1e-6 { r[2] } else { 1.0 },
        if r[3].abs() > 1e-6 { r[3] } else { 1.0 },
    );
    for y in 0..size.1 {
        for x in 0..size.0 {
            let (u, v) = (
                (x as f32 + 0.5) / size.0 as f32,
                (y as f32 + 0.5) / size.1 as f32,
            );
            let i = (y * size.0 + x) as usize;
            // In the alpha map's gamma space, as the blend (unconfirmed
            // against a real file: see the module's header).
            let beta = maps
                .beta
                .as_ref()
                .map_or(0.0, |b| picture_at(b, u, v).powf(exponent));
            let beta_byte = (beta * 255.0).round() as u8;
            let place = warp_at(&maps.warp, u, v).map(|p| match content {
                Content::Buffer => p,
                Content::Region => [(p[0] - r[0]) / rw, (p[1] - r[1]) / rh],
            });
            let inside = |p: [f32; 2]| p.iter().all(|c| *c >= -EDGE && *c <= 1.0 + EDGE);
            match place.filter(|p| inside(*p)) {
                Some(p) => {
                    let alpha = maps
                        .alpha
                        .as_ref()
                        .map_or(1.0, |a| picture_at(a, u, v).powf(exponent));
                    map.place[i] = crate::mapped::pack_place(p);
                    map.how[i] = [255, 1, (alpha * 255.0).round() as u8, 255 - beta_byte];
                }
                None => map.how[i] = [0, 0, 0, 255 - beta_byte],
            }
        }
    }
    map
}

#[cfg(test)]
#[path = "mpcdi_tests.rs"]
pub(crate) mod tests;
