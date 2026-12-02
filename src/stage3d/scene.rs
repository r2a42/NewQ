//! The neutral types the 3D renderer (`render3d`) draws: plain meshes, what
//! paints them, where they are and the camera. Nothing here knows about wgpu.
//!
//! Conventions, the same everywhere a `Scene` is made or drawn:
//! - The world is right-handed, Y up, in metres.
//! - A triangle whose corners go counter-clockwise, seen from in front, faces
//!   you (front faces are CCW). Normals point out of the front.
//! - UVs: (0, 0) is the top-left of a picture, (1, 1) the bottom-right
//!   (v grows downwards, as image rows do).
//! - A screen's place in its picture comes from `CanvasFrom`: its UVs
//!   through a `region`, `[x, y, w, h]` in 0..1 of the picture, the same as
//!   `show::PartOf::area` (the part of the picture a mesh's 0..1 UVs cover;
//!   `picture_uv = region.xy + uv * region.zw`), or a throw from a seat
//!   (world to picture). The renderer applies it.
//! - `Part::transform` is column-major: `transform[col][row]`, so the
//!   translation is `transform[3][0..3]`.

// The renderer and the Preview pane's 3D mode use these (integration).
#![allow(dead_code)]

use crate::show::OutputId;
use std::sync::Arc;

/// Triangles, indexed. `positions`, `normals` and `uvs` have one entry per
/// vertex; `indices` three per triangle, CCW at the front.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

impl Mesh {
    pub fn triangles(&self) -> usize {
        self.indices.len() / 3
    }

    /// A hash of the mesh's contents, for `Part::mesh_key`.
    pub fn content_key(&self) -> u64 {
        let mut h = Fnv::new();
        for p in &self.positions {
            p.iter().for_each(|v| h.f32(*v));
        }
        for n in &self.normals {
            n.iter().for_each(|v| h.f32(*v));
        }
        for t in &self.uvs {
            t.iter().for_each(|v| h.f32(*v));
        }
        for i in &self.indices {
            h.bytes(&i.to_le_bytes());
        }
        h.0
    }
}

/// What a part is painted with.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    /// Linear RGBA, 0..1 (premultiplied alpha is not assumed: a = 1 is opaque).
    Colour([f32; 4]),
    /// A picture, `width * height * 4` bytes of sRGB RGBA, rows top first.
    /// `key` is a hash of its contents (or a stable id), for caching.
    Image {
        rgba: Arc<Vec<u8>>,
        width: u32,
        height: u32,
        key: u64,
    },
    /// A display's picture as it is now, at the places `from` gives (see
    /// the module's conventions). The renderer is given the displays'
    /// pictures; one it doesn't have is drawn as it would draw a missing
    /// texture.
    Output { output: OutputId, from: CanvasFrom },
}

/// Where a screen's part finds its place in its display's picture (one value
/// for the 3D views, the bake, the live pass and the CPU reference).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CanvasFrom {
    /// From its mesh's UVs, through `region` (`[x, y, w, h]`, the module's
    /// conventions): `place = region.xy + uv * region.zw`, every screen's way
    /// before 0.29 (*Each screen its part*). `wrap`: UVs outside 0..1 are
    /// wrapped (`fract`; NaN is 0) and its edge isn't faded (a model's own
    /// texture layout, whose islands would show seams); false for the
    /// built-in shapes, whose UVs are 0..1 exactly.
    Uv { region: [f32; 4], wrap: bool },
    /// Thrown from a seat (`stage3d::layout`, *Seen from a seat* or *Straight
    /// across*): `matrix` (column-major) takes a point of the room to
    /// `(u w, v w, depth, w)`. In the throw where `depth > 0`, `w > 0` and
    /// `(u, v)` is within 0..1 (u right, v down, as a picture's); black
    /// elsewhere (outside the throw, behind the seat). Never faded.
    Throw { matrix: [[f32; 4]; 4] },
}

impl CanvasFrom {
    /// The whole picture through the UVs.
    pub const WHOLE: CanvasFrom = CanvasFrom::Uv {
        region: [0.0, 0.0, 1.0, 1.0],
        wrap: false,
    };

    /// `region` of the picture through the UVs.
    pub fn uv(region: [f32; 4]) -> CanvasFrom {
        CanvasFrom::Uv {
            region,
            wrap: false,
        }
    }

    /// As every user reads it: a region that isn't numbers is the whole
    /// picture; a throw's matrix that isn't is no throw at all (black).
    pub fn sane(self) -> CanvasFrom {
        match self {
            CanvasFrom::Uv { region, wrap } if region.iter().all(|v| v.is_finite()) => {
                CanvasFrom::Uv { region, wrap }
            }
            CanvasFrom::Uv { wrap, .. } => CanvasFrom::Uv {
                region: [0.0, 0.0, 1.0, 1.0],
                wrap,
            },
            CanvasFrom::Throw { matrix } if matrix.iter().flatten().all(|v| v.is_finite()) => {
                CanvasFrom::Throw { matrix }
            }
            CanvasFrom::Throw { .. } => CanvasFrom::Throw {
                matrix: [[0.0; 4]; 4],
            },
        }
    }

    /// Its region, when it is one (`Uv`).
    pub fn region(self) -> Option<[f32; 4]> {
        match self {
            CanvasFrom::Uv { region, .. } => Some(region),
            CanvasFrom::Throw { .. } => None,
        }
    }

    /// Hashed for a key (`lensmap::still_key`, a frame's shot).
    pub fn hash_into(self, h: &mut Fnv) {
        match self {
            CanvasFrom::Uv { region, wrap } => {
                h.bytes(&[1, u8::from(wrap)]);
                region.iter().for_each(|v| h.f32(*v));
            }
            CanvasFrom::Throw { matrix } => {
                h.bytes(&[2]);
                matrix.iter().flatten().for_each(|v| h.f32(*v));
            }
        }
    }
}

/// A mesh placed in the world.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub mesh: Arc<Mesh>,
    /// Stable while the mesh is the same, for caching its upload.
    pub mesh_key: u64,
    /// Model to world, metres, Y up; column-major (`transform[col][row]`).
    pub transform: [[f32; 4]; 4],
    pub paint: Paint,
    /// The screen it is a piece of (`Stage3d::scene` sets it); None for the
    /// venue, a projector's body and anything else.
    pub surface: Option<crate::stage3d::SurfaceId>,
    /// Shaded by the light (a venue), or drawn at full brightness (a screen).
    pub lit: bool,
    /// How it takes a projector's light (the Light view).
    pub catch: Catch,
}

/// How a part takes a projector's light when a view's light is on: how
/// much it gives back, and on which side it counts (`stage3d::light`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Catch {
    /// A screen's gain (1 a matt white screen). A lit part (the venue)
    /// gives back its own colour instead.
    pub gain: f32,
    /// Light counts only on its front (a front-projection screen, whose
    /// normals are its front); else on either side (a rear-projection
    /// screen, a venue's walls, wound either way).
    pub front_only: bool,
    /// An LED screen (`Show::kind_of`): no projector's light lands on it,
    /// so it keeps its own picture in the light, and a lens map leaves it
    /// unfed (only in the way).
    pub led: bool,
}

impl Default for Catch {
    fn default() -> Catch {
        Catch {
            gain: 1.0,
            front_only: false,
            led: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub up: [f32; 3],
    /// The picture's height as an angle, top to bottom. With a `shift`, the
    /// picture is this tall but off the view's axis.
    pub fov_y_deg: f32,
    pub near: f32,
    pub far: f32,
    /// How far the picture's middle is off the view's axis, as a share of
    /// its width (x, right) and height (y, up): a projector's lens shift
    /// (0.5 up puts the picture's bottom edge on the axis). 0 for an
    /// ordinary camera.
    pub shift: [f32; 2],
    /// A picture shape of its own, width per height (a projector's): drawn
    /// into a target of another shape, the view is widened (or made taller)
    /// round it, so the whole picture is seen and nothing is stretched.
    /// None: the target's shape.
    pub aspect: Option<f32>,
}

impl Default for Camera {
    /// Standing 10 m back from the origin at eye height, looking at it.
    fn default() -> Self {
        Camera {
            eye: [0.0, 1.7, 10.0],
            target: [0.0, 1.7, 0.0],
            up: [0.0, 1.0, 0.0],
            fov_y_deg: 50.0,
            near: 0.05,
            far: 2000.0,
            shift: [0.0; 2],
            aspect: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub parts: Vec<Part>,
    /// The projectors whose light a view with its light on throws on the
    /// parts (at most `light::MAX_THROWS`; `stage_live` adds them to the
    /// scene those views draw).
    pub throws: Vec<Throw>,
}

/// One projector's light, as the renderer wants it: what `stage3d::light`
/// sums, in numbers a shader can use (`light::throw_of` makes one).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Throw {
    /// World to the projector's clip space (its off-axis lens, reversed
    /// depth, as `Camera::view_projection`).
    pub view_proj: [[f32; 4]; 4],
    /// Where the lens is.
    pub eye: [f32; 3],
    /// Which way it points (one long).
    pub axis: [f32; 3],
    /// Lux on a wall square to the lens one metre away
    /// (`light::lux_at_one_metre`).
    pub lux_at_one_metre: f32,
    /// How its pixels' values become light.
    pub gamma: f32,
    /// Its layer in the throws' picture array.
    pub layer: u32,
    /// The layer holds its display's picture as the display sends it; else
    /// it throws plain white (a projector with no display yet).
    pub picture: bool,
    /// One pixel's width one metre from the lens (metres): the Pixel size
    /// view.
    pub pixel_at_one_metre: f32,
    pub on: bool,
}

/// The identity matrix, column-major.
pub const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// FNV-1a, 64 bits: a stable content hash (`std`'s hasher may change between
/// releases, and these keys only need to tell meshes and pictures apart).
pub(crate) struct Fnv(pub u64);

impl Fnv {
    pub fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    pub fn bytes(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= u64::from(*x);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub fn f32(&mut self, v: f32) {
        self.bytes(&v.to_bits().to_le_bytes());
    }
}
