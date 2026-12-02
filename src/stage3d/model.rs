//! Screens made of a model (`SurfaceShape::Model`, plan
//! `.claude/notes/model-screens-plan.md` section 2), pure: a model file read
//! (`load::read_model_file`) made into a screen's pieces, its box in its own
//! frame, the checks said on its row, and its corners for a line-up.
//!
//! A model screen's own frame is the file's, in metres and Y up: its
//! numbers times its `units`, turned by its `up` (`file_to_screen`). A
//! screen made of a venue object has the venue's placement, so it stays
//! where it is in the room.

use super::geometry::{self, Mat4, Piece};
use super::load::{self, Bounds, ModelFile};
use super::scene::{Fnv, Mesh};
use super::{LengthUnit, LoadedModel, ModelKey, SurfaceShape, UpAxis, WHOLE};

/// Every model screen of `stage` read at once, each file once, through
/// `locate`: for a worker that draws the stage by itself (Test Mode's
/// stage trial; reads files, never on the main thread). What was read, and
/// for each model that wasn't, why (a sentence naming its file).
pub fn read_all(
    stage: &super::Stage3d,
    locate: &dyn Fn(&std::path::Path) -> load::Found,
) -> (super::LoadedModels, Vec<String>) {
    let mut by_file: std::collections::BTreeMap<std::path::PathBuf, Vec<ModelKey>> =
        Default::default();
    for k in stage.model_keys() {
        by_file.entry(k.path.clone()).or_default().push(k);
    }
    let mut read = super::LoadedModels::default();
    let mut unread = Vec::new();
    for (path, keys) in by_file {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        match load::read_model_file(&path, locate) {
            Ok(file) => {
                for k in keys {
                    match loaded_model(&file, &k, &name) {
                        Ok((m, _)) => {
                            read.read.insert(k, std::sync::Arc::new(m));
                        }
                        Err(why) => unread.push(why),
                    }
                }
            }
            Err(load::Unread::Failed(why)) => {
                unread.push(format!("{name} couldn't be read: {why}"))
            }
            Err(load::Unread::Arriving) => unread.push(format!("{name} is still arriving")),
        }
    }
    (read, unread)
}

/// A model screen's triangles past this many are left out (said on its
/// row): every view draws them and every map bakes them. (A scene made
/// again shares its pieces and their keys, worked out as read: nothing of
/// it is copied on the main thread.)
pub const MAX_SCREEN_TRIANGLES: usize = 200_000;
/// All model screens together past this many: said on the Screens tab (the
/// 3D views and the maps may be slow).
pub const WARN_ALL_TRIANGLES: usize = 1_000_000;
/// A line-up snaps to at most this many of a model screen's corners.
pub const MAX_CORNERS: usize = 2_000;
/// The picture layout check's grid, each way.
const UV_GRID: usize = 128;
/// The picture layout check tries at most this many grid cells in all (a
/// thousand triangles each over the whole picture); past it the layout is
/// `UvLayout::NotChecked`, never a reading that hangs.
pub const UV_CHECK_CELLS: u64 = 1 << 24;

/// The file's coordinates to the screen's own frame: metres, Y up.
pub fn file_to_screen(units: LengthUnit, up: UpAxis) -> Mat4 {
    geometry::mul(&up.to_y_up(), &geometry::scale(units.metres()))
}

/// `b` (in the file's coordinates) in the screen's own frame, as stored in
/// `SurfaceShape::Model::bounds` (min, max): the box round its eight
/// corners, turned and scaled.
pub fn screen_bounds(b: &Bounds, units: LengthUnit, up: UpAxis) -> [[f32; 3]; 2] {
    let m = file_to_screen(units, up);
    box_round(&m, b.min, b.max)
}

/// The box round the box `min..max` placed by `m`.
fn box_round(m: &Mat4, min: [f32; 3], max: [f32; 3]) -> [[f32; 3]; 2] {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for i in 0..8 {
        let c = [0, 1, 2].map(|k| if i >> k & 1 == 0 { min[k] } else { max[k] });
        let q = geometry::point(m, c);
        for k in 0..3 {
            lo[k] = lo[k].min(q[k]);
            hi[k] = hi[k].max(q[k]);
        }
    }
    [lo, hi]
}

/// Stored bounds made again for new `units` and `up` (the row's menus):
/// back to the file's coordinates by the old, out by the new.
pub fn rebound(
    bounds: [[f32; 3]; 2],
    from: (LengthUnit, UpAxis),
    to: (LengthUnit, UpAxis),
) -> [[f32; 3]; 2] {
    let Some((min, max)) = sane_bounds(&bounds) else {
        return bounds;
    };
    // (`to_y_up` undone: a turn the other way.)
    let undo_up = match from.1 {
        UpAxis::Y => super::scene::IDENTITY,
        UpAxis::Z => geometry::rotation_x(90.0),
    };
    let back = geometry::mul(&geometry::scale(1.0 / from.0.metres()), &undo_up);
    let file = box_round(&back, min, max);
    box_round(&file_to_screen(to.0, to.1), file[0], file[1])
}

/// Stored bounds that can be used: every number finite, min no more than
/// max, not the unwritten zeros, not beyond a few kilometres. They come
/// from a file: never trusted, never clamped.
pub fn sane_bounds(b: &[[f32; 3]; 2]) -> Option<([f32; 3], [f32; 3])> {
    let [min, max] = *b;
    let ok = (0..3).all(|k| {
        min[k].is_finite()
            && max[k].is_finite()
            && min[k] <= max[k]
            && min[k].abs() < 1e4
            && max[k].abs() < 1e4
    });
    (ok && *b != [[0.0; 3]; 2]).then_some((min, max))
}

/// The stored box of a model shape (`sane_bounds`); None for any other
/// shape, or one whose bounds aren't written.
pub fn stored_box(shape: &SurfaceShape) -> Option<([f32; 3], [f32; 3])> {
    match shape {
        SurfaceShape::Model { bounds, .. } => sane_bounds(bounds),
        _ => None,
    }
}

/// How a model screen's picture layout (its UVs) stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UvLayout {
    Fine,
    /// Some triangles have none.
    None,
    /// Parts of it lie over each other: the same part of the picture is on
    /// two places.
    Overlaps,
    /// Too big to check (`UV_CHECK_CELLS`).
    NotChecked,
}

/// What reading a model screen found: said in words on its row.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelChecks {
    /// Its triangles in the file.
    pub triangles: usize,
    /// Of those, left out past `MAX_SCREEN_TRIANGLES`.
    pub left_out: usize,
    pub uvs: UvLayout,
    /// What the file's reading said (parts it can't read).
    pub warnings: Vec<String>,
    /// Its box in its own frame and its triangles as read, as import writes
    /// them into the shape (`SurfaceShape::Model::bounds`, `triangles`):
    /// when the stored ones differ, the file changed since (`size_changed`).
    /// None when it has no box that can be used.
    pub size: Option<([[f32; 3]; 2], u32)>,
}

impl ModelChecks {
    /// Its words, one line each.
    pub fn words(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self.uvs {
            UvLayout::Fine => {}
            UvLayout::None => out.push(NO_UVS_WORDS.to_string()),
            UvLayout::Overlaps => out.push(OVERLAP_WORDS.to_string()),
            UvLayout::NotChecked => out.push(NOT_CHECKED_WORDS.to_string()),
        }
        if self.left_out > 0 {
            out.push(format!(
                "It has {} triangles: only the first {} are drawn. Simplify it in your 3D \
                 program (a decimate modifier) for the whole of it.",
                group_digits(self.triangles),
                group_digits(MAX_SCREEN_TRIANGLES)
            ));
        }
        out.extend(self.warnings.iter().cloned());
        out
    }
}

/// How a model screen's file stands on this computer (`StageShared`'s
/// `model_status`, said on its row).
#[derive(Clone, Debug, PartialEq)]
pub enum ModelStatus {
    /// Being read.
    Loading,
    /// On a show network's computer: still coming from the primary.
    Arriving,
    /// A sentence for the user.
    Failed(String),
    Read(ModelChecks),
}

impl ModelStatus {
    /// Its words on the row: "loading", "still arriving", "failed: why", or
    /// what reading it found.
    pub fn words(&self) -> Vec<String> {
        match self {
            ModelStatus::Loading => vec!["Loading its model…".into()],
            ModelStatus::Arriving => vec![
                "Its model is still arriving from the primary: it is drawn once it is here.".into(),
            ],
            ModelStatus::Failed(why) => vec![format!("Its model failed to load: {why}")],
            ModelStatus::Read(c) => c.words(),
        }
    }
}

/// A model screen with no picture layout.
pub const NO_UVS_WORDS: &str = "No picture layout: lay its canvas out from a seat.";
/// A model screen whose picture layout lies over itself.
pub const OVERLAP_WORDS: &str = "Its picture layout overlaps itself: the same part of the \
                                 picture is on more than one place. Lay its canvas out from a \
                                 seat, or lay out its UVs again in your 3D program.";

/// A model screen whose picture layout is too big to check.
pub const NOT_CHECKED_WORDS: &str = "Its picture layout is too big to check for overlaps: if \
                                     part of the picture shows in two places, lay its canvas \
                                     out from a seat.";

/// What a model screen showing `key` is made of, from `file` (read for it),
/// and what was found. An object not in the file is a failure in words.
pub fn loaded_model(
    file: &ModelFile,
    key: &ModelKey,
    file_name: &str,
) -> Result<(LoadedModel, ModelChecks), String> {
    let object = key.object.as_deref();
    let (Some(mut mesh), Some(info)) = (file.mesh_of(object), file.object(object)) else {
        return Err(match object {
            Some(o) => format!("{file_name} has no object called \"{o}\"."),
            None => format!("{file_name} has no triangles to show."),
        });
    };
    let triangles = mesh.indices.len() / 3;
    let left_out = triangles.saturating_sub(MAX_SCREEN_TRIANGLES);
    if left_out > 0 {
        mesh.indices.truncate(MAX_SCREEN_TRIANGLES * 3);
    }
    let uvs = if !info.uvs {
        UvLayout::None
    } else {
        match uv_check(&mesh, UV_CHECK_CELLS).overlaps {
            Some(true) => UvLayout::Overlaps,
            Some(false) => UvLayout::Fine,
            None => UvLayout::NotChecked,
        }
    };
    let size = info
        .bounds
        .map(|b| screen_bounds(&b, key.units, key.up))
        .filter(|b| sane_bounds(b).is_some())
        .map(|b| (b, u32::try_from(info.triangles).unwrap_or(u32::MAX)));
    let transform = file_to_screen(key.units, key.up);
    let mut h = Fnv::new();
    let pieces: Vec<Piece> = load::split_mesh(mesh, load::MAX_PART_VERTICES)
        .into_iter()
        .map(|mesh| {
            let key = mesh.content_key();
            h.bytes(&key.to_le_bytes());
            Piece {
                mesh: std::sync::Arc::new(mesh),
                key: Some(key),
                transform,
                region: WHOLE,
                wrap: true,
            }
        })
        .collect();
    transform.iter().flatten().for_each(|v| h.f32(*v));
    Ok((
        LoadedModel { pieces, key: h.0 },
        ModelChecks {
            triangles,
            left_out,
            uvs,
            warnings: file.warnings.clone(),
            size,
        },
    ))
}

/// The box and triangles to write into model shape `shape` for its file as
/// read (`checks.size`), when the stored ones are not those: the file was
/// exported again larger or moved, or they are missing or can't be used.
/// None when they agree (to a tenth of a millimetre a metre), or for any
/// other shape. The stored ones are what every computer works out kinds and
/// maps from (plan decision 2): the primary writes these into the show,
/// and the followers get them with it.
pub fn size_changed(shape: &SurfaceShape, checks: &ModelChecks) -> Option<([[f32; 3]; 2], u32)> {
    let SurfaceShape::Model {
        bounds, triangles, ..
    } = shape
    else {
        return None;
    };
    let (now, tris) = checks.size?;
    sane_bounds(&now)?;
    let near = |a: f32, b: f32| (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0);
    let same = sane_bounds(bounds).is_some()
        && (0..2).all(|i| (0..3).all(|k| near(bounds[i][k], now[i][k])))
        && *triangles == tris;
    (!same).then_some((now, tris))
}

/// Bring every model screen of `stage` whose file has changed size
/// (`size_changed`, by what `status` says was read) up to date. True when
/// one was. Only where the show may be edited: the primary, in edit mode,
/// with no test running.
pub fn bring_sizes_up_to_date(
    stage: &mut super::Stage3d,
    status: &std::collections::BTreeMap<ModelKey, ModelStatus>,
) -> bool {
    let changed = sizes_changed(stage, status);
    for (id, now, tris) in &changed {
        if let Some(s) = stage.surface_mut(*id)
            && let SurfaceShape::Model {
                bounds, triangles, ..
            } = &mut s.shape
        {
            *bounds = *now;
            *triangles = *tris;
        }
    }
    !changed.is_empty()
}

/// The model screens of `stage` whose file has changed size
/// (`size_changed`, by what `status` says was read), and the box and
/// triangles to write.
pub fn sizes_changed(
    stage: &super::Stage3d,
    status: &std::collections::BTreeMap<ModelKey, ModelStatus>,
) -> Vec<(super::SurfaceId, [[f32; 3]; 2], u32)> {
    stage
        .surfaces
        .iter()
        .filter_map(|s| {
            let Some(ModelStatus::Read(checks)) =
                ModelKey::of(&s.shape).and_then(|k| status.get(&k))
            else {
                return None;
            };
            let (now, tris) = size_changed(&s.shape, checks)?;
            Some((s.id, now, tris))
        })
        .collect()
}

/// Why a model screen's changed size can't be written into the show here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeHeld {
    ShowMode,
    Test,
    /// A follower of a show network: the primary writes it.
    Follower,
}

/// The words on a model screen's row when its file's size has changed and
/// the show can't be brought up to date here (`held`).
pub fn size_changed_words(now: [[f32; 3]; 2], triangles: u32, held: SizeHeld) -> String {
    let [w, h, d] = [0, 1, 2].map(|k| now[1][k] - now[0][k]);
    let when = match held {
        SizeHeld::ShowMode => "Switch to edit mode to bring it up to date.",
        SizeHeld::Test => "It is brought up to date once the test stops.",
        SizeHeld::Follower => "The primary brings it up to date.",
    };
    format!(
        "Its file has changed since the screen was made: it is now {w:.2} × {h:.2} × {d:.2} m, \
         {} triangles. Until the show is brought up to date, which projectors reach it, whether \
         it is a projection screen or an LED one, and what the mapped projectors put on it are \
         worked out from its old size. {when}",
        group_digits(triangles as usize)
    )
}

/// `uv_check` within `UV_CHECK_CELLS`: true only when it found an overlap.
pub fn uv_overlaps(mesh: &Mesh) -> bool {
    uv_check(mesh, UV_CHECK_CELLS).overlaps == Some(true)
}

/// What `uv_check` found, and how many grid cells it tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvChecked {
    /// None: not decided within the cells it may try.
    pub overlaps: Option<bool>,
    pub cells_tried: u64,
}

/// Whether `mesh`'s picture layout lies over itself: its triangles, their
/// UVs wrapped into 0..1 as the picture is, drawn on a `UV_GRID` grid; more
/// than one cell in a hundred of those covered had two triangles' centres
/// on it. Cheap and rough: a fold of a few cells isn't seen, an edge shared
/// never counts (a cell is a triangle's only when its centre is inside).
/// It stops once the answer can't change (more cells twice than a hundredth
/// of the whole grid), and tries no more than `most` cells in all: a
/// triangle that would take it past is not tried, and the answer is None.
pub fn uv_check(mesh: &Mesh, most: u64) -> UvChecked {
    let n = UV_GRID;
    let mut count = vec![0u8; n * n];
    let (mut covered, mut twice, mut tried) = (0usize, 0usize, 0u64);
    // Wrapped as the shaders wrap them (`fract`); NaN and infinite are 0.
    let wrap = |v: f32| {
        if v.is_finite() { v - v.floor() } else { 0.0 }
    };
    for t in mesh.indices.as_chunks::<3>().0 {
        let Some(c) = t
            .iter()
            .map(|i| mesh.uvs.get(*i as usize).copied())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        // The triangle moved as a whole into 0..1 by its first corner.
        let shift = [c[0][0] - wrap(c[0][0]), c[0][1] - wrap(c[0][1])];
        if !shift.iter().all(|s| s.is_finite()) {
            continue;
        }
        let p: Vec<[f32; 2]> = c
            .iter()
            .map(|q| [(q[0] - shift[0]) * n as f32, (q[1] - shift[1]) * n as f32])
            .collect();
        let lo = |k: usize| p.iter().map(|q| q[k]).fold(f32::INFINITY, f32::min);
        let hi = |k: usize| p.iter().map(|q| q[k]).fold(f32::NEG_INFINITY, f32::max);
        let (x0, x1, y0, y1) = (lo(0), hi(0), lo(1), hi(1));
        // (A triangle more than twice the picture across is left out: it
        // wraps over itself whatever.)
        if !(x0.is_finite() && x1.is_finite() && y0.is_finite() && y1.is_finite())
            || x1 - x0 > 2.0 * n as f32
            || y1 - y0 > 2.0 * n as f32
        {
            continue;
        }
        let area =
            (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
        if area.abs() < 1e-9 {
            continue;
        }
        let inside = |x: f32, y: f32| {
            let e =
                |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
            let (d0, d1, d2) = (e(p[0], p[1]), e(p[1], p[2]), e(p[2], p[0]));
            if area > 0.0 {
                d0 > 0.0 && d1 > 0.0 && d2 > 0.0
            } else {
                d0 < 0.0 && d1 < 0.0 && d2 < 0.0
            }
        };
        let (cx0, cx1) = ((x0 - 0.5).ceil() as i64, (x1 - 0.5).floor() as i64);
        let (cy0, cy1) = ((y0 - 0.5).ceil() as i64, (y1 - 0.5).floor() as i64);
        let cells = (cx1 - cx0 + 1).max(0) as u64 * (cy1 - cy0 + 1).max(0) as u64;
        if tried + cells > most {
            return UvChecked {
                overlaps: None,
                cells_tried: tried,
            };
        }
        tried += cells;
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                if inside(cx as f32 + 0.5, cy as f32 + 0.5) {
                    let gx = cx.rem_euclid(n as i64) as usize;
                    let gy = cy.rem_euclid(n as i64) as usize;
                    let c = &mut count[gy * n + gx];
                    match *c {
                        0 => covered += 1,
                        1 => twice += 1,
                        _ => {}
                    }
                    *c = c.saturating_add(1);
                }
            }
        }
        // Decided: however much more is covered, it can't be more than the
        // grid.
        if twice * 100 > n * n {
            return UvChecked {
                overlaps: Some(true),
                cells_tried: tried,
            };
        }
    }
    UvChecked {
        overlaps: Some(covered > 0 && twice * 100 > covered),
        cells_tried: tried,
    }
}

/// A model screen's corners in its own frame, for a line-up to snap to: its
/// pieces' corners, each once (to a millimetre), at most `MAX_CORNERS`
/// (every so many of them past that).
pub fn corners_of(model: &LoadedModel) -> Vec<[f32; 3]> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for piece in &model.pieces {
        for v in &piece.mesh.positions {
            let c = geometry::point(&piece.transform, *v);
            if !c.iter().all(|x| x.is_finite()) {
                continue;
            }
            let q = c.map(|x| (x * 1000.0).round() as i64);
            if seen.insert(q) {
                out.push(c);
            }
        }
    }
    if out.len() > MAX_CORNERS {
        let step = out.len().div_ceil(MAX_CORNERS);
        out = out.into_iter().step_by(step).collect();
    }
    out
}

/// The venue object a ray from the eye at `origin` along `dir` (one long)
/// meets first, in `scene` as the views draw it (the venue's parts first,
/// as `Stage3d::scene` puts them): its name. None when it meets none (or
/// the venue isn't in the scene). Every triangle of the venue is tried: for
/// a click, never per frame.
pub fn venue_object_at(
    scene: &super::scene::Scene,
    loaded: &load::LoadedVenue,
    origin: [f32; 3],
    dir: [f32; 3],
) -> Option<String> {
    let mut best: Option<(f32, u32)> = None;
    for (i, venue_part) in loaded.parts.iter().enumerate() {
        let Some(part) = scene.parts.get(i) else {
            break;
        };
        if !part.lit || part.mesh_key != venue_part.mesh_key {
            break;
        }
        let world: Vec<[f32; 3]> = part
            .mesh
            .positions
            .iter()
            .map(|p| geometry::point(&part.transform, *p))
            .collect();
        for (t, tri) in part.mesh.indices.as_chunks::<3>().0.iter().enumerate() {
            let (Some(a), Some(b), Some(c)) = (
                world.get(tri[0] as usize),
                world.get(tri[1] as usize),
                world.get(tri[2] as usize),
            ) else {
                continue;
            };
            if let Some(d) = ray_meets(origin, dir, *a, *b, *c)
                && best.is_none_or(|(bd, _)| d < bd)
                && let Some(o) = venue_part.object_of(t as u32)
            {
                best = Some((d, o));
            }
        }
    }
    let (_, o) = best?;
    loaded.objects.get(o as usize).map(|o| o.name.clone())
}

/// How far along the ray a triangle is met (either face), Möller and
/// Trumbore's way; None when it isn't.
fn ray_meets(o: [f32; 3], d: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Option<f32> {
    let e1 = geometry::sub(b, a);
    let e2 = geometry::sub(c, a);
    let p = geometry::cross(d, e2);
    let det = geometry::dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = geometry::sub(o, a);
    let u = geometry::dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = geometry::cross(s, e1);
    let v = geometry::dot(d, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = geometry::dot(e2, q) * inv;
    (t > 1e-6 && t.is_finite()).then_some(t)
}

/// `corners_of`, kept for the last few models asked about (by their `key`):
/// the line-up asks every frame.
pub fn corners_kept(model: &LoadedModel) -> std::sync::Arc<Vec<[f32; 3]>> {
    use std::cell::RefCell;
    use std::sync::Arc;
    type Kept = Vec<(u64, Arc<Vec<[f32; 3]>>)>;
    thread_local! {
        static KEPT: RefCell<Kept> = const { RefCell::new(Vec::new()) };
    }
    KEPT.with(|k| {
        let mut k = k.borrow_mut();
        if let Some((_, c)) = k.iter().find(|(key, _)| *key == model.key) {
            return c.clone();
        }
        let c = Arc::new(corners_of(model));
        if k.len() >= 8 {
            k.remove(0);
        }
        k.push((model.key, c.clone()));
        c
    })
}

/// What a model screen is called on its row: "Wall in hall.glb", or the
/// file's name for all of it.
pub fn model_words(shape: &SurfaceShape) -> Option<String> {
    let SurfaceShape::Model { path, object, .. } = shape else {
        return None;
    };
    let file = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    Some(match object {
        Some(o) => format!("{o} in {file}"),
        None => file,
    })
}

pub fn group_digits(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "model_bake_tests.rs"]
pub(crate) mod bake_tests;
