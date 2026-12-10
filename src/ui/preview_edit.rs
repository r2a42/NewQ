//! Arranging pictures on the preview (WATCHOUT's stage, QLab's video surface
//! editor): the selected cues' pictures get an outline with eight handles, a
//! centre and a rotate handle on every display they play on, drawn from the
//! cue's stored geometry (`MediaCue::transform`) whether it plays or not (a
//! dashed ghost when it doesn't). Drag inside to move, a corner to scale
//! keeping the shape (Shift frees it), an edge to scale one way, with Alt
//! (Option) a side to crop it; snapping to the display's edges and middle
//! and to the other pictures up there (Ctrl/Cmd: none). The wheel zooms
//! about the pointer, a middle drag (or a drag on nothing) pans, F or *Fit*
//! fits the display again. Nothing of it in Show mode.
//!
//! The maths is pure (`Placed`, `ViewMap`, `View`, the drags and `snap`) and
//! tested against the compositor's own `gpu::fit_rect`/`gpu::layer_placement`.
//! Everything is worked in display pixels: the pixels of the picture a
//! display's layers are laid out on (`PreviewOutput::picture`), y down.

use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

use super::{UiState, theme, within};
use crate::engine::{Engine, LayerSource};
use crate::gpu::Homography;
use crate::show::{CueId, CueKind, Fit, LayerTransform, OutputId, Show};

// ----- The maths ---------------------------------------------------------------

/// The least a picture is scaled to by a drag (it never flips by a drag).
pub(crate) const LEAST_SCALE: f32 = 0.01;
/// The most of the picture a crop leaves out (`gpu::layer_placement`'s limit).
pub(crate) const MOST_CROP: f32 = 0.99;
/// The most a drag crops from one side (the inspector's own limit, so it
/// never puts a dragged crop back).
pub(crate) const SIDE_CROP: f32 = 0.95;
/// How near (screen points) a snap takes hold.
pub(crate) const SNAP_REACH: f32 = 8.0;
/// How near (screen points) a handle is taken.
pub(crate) const GRIP_REACH: f32 = 7.0;
/// How far the rotate handle stands off the top edge (screen points).
pub(crate) const ROTATE_STICK: f32 = 22.0;
/// How long a dragged preview may go undrawn before its drag is over.
const GONE_AFTER: std::time::Duration = std::time::Duration::from_millis(150);
/// How far (screen points) a press moves before it is a drag, not a click.
pub(crate) const CLICK_SLOP: f32 = 2.0;
/// The zoom's limits: out to a quarter, in to eight times (fewer on a big
/// preview: `most_zoom`).
pub(crate) const LEAST_ZOOM: f32 = 0.25;
pub(crate) const MOST_ZOOM: f32 = 8.0;
/// The largest a zoomed picture is drawn, in pixels (a viewport must stay well
/// inside the GPU's limits, `set_viewport`).
const MOST_ZOOMED_PX: f32 = 6000.0;

fn finite(v: f32, or: f32) -> f32 {
    if v.is_finite() { v } else { or }
}

/// A scale that can be divided by: a number, and not nearly 0.
fn usable_scale(v: f32) -> f32 {
    let v = finite(v, 1.0);
    if v.abs() < 1e-4 {
        if v < 0.0 { -1e-4 } else { 1e-4 }
    } else {
        v
    }
}

/// The crop the compositor uses: left, top, right, bottom, each a number from
/// 0, the pair across (and down) leaving at least 1 % (`gpu::layer_placement`).
pub(crate) fn sane_crop(t: &LayerTransform) -> [f32; 4] {
    let cl = within(finite(t.crop[0], 0.0), 0.0, MOST_CROP);
    let ct = within(finite(t.crop[1], 0.0), 0.0, MOST_CROP);
    let cr = within(finite(t.crop[2], 0.0), 0.0, MOST_CROP - cl);
    let cb = within(finite(t.crop[3], 0.0), 0.0, MOST_CROP - ct);
    [cl, ct, cr, cb]
}

/// The size (display pixels) a `source`-sized picture is fitted to on a
/// `display`-sized display, before its scale and crop: `gpu::fit_rect`.
pub(crate) fn fitted_size(source: (u32, u32), display: (u32, u32), fit: Fit) -> Vec2 {
    let r = crate::gpu::fit_rect(source, display, fit.here());
    vec2(
        (r[2] - r[0]) * 0.5 * display.0.max(1) as f32,
        (r[1] - r[3]) * 0.5 * display.1.max(1) as f32,
    )
}

/// A side of a picture's box: x and y each -1 (left, top), 0 (middle) or 1
/// (right, bottom). A corner has both, an edge one.
pub(crate) type Side = (i8, i8);

/// The corners, then the edges.
pub(crate) const SIDES: [Side; 8] = [
    (-1, -1),
    (1, -1),
    (1, 1),
    (-1, 1),
    (0, -1),
    (1, 0),
    (0, 1),
    (-1, 0),
];

/// What a press takes hold of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grip {
    Move,
    Side(Side),
    Rotate,
}

/// A picture placed on its display: where the compositor draws it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placed {
    /// The display's size in pixels.
    pub display: Vec2,
    /// The picture's fitted size (`fitted_size`).
    pub fitted: Vec2,
    pub t: LayerTransform,
}

impl Placed {
    pub fn new(source: (u32, u32), display: (u32, u32), fit: Fit, t: LayerTransform) -> Placed {
        Placed {
            display: vec2(display.0.max(1) as f32, display.1.max(1) as f32),
            fitted: fitted_size(source, display, fit),
            t,
        }
    }

    fn scale(&self) -> Vec2 {
        vec2(usable_scale(self.t.scale_x), usable_scale(self.t.scale_y))
    }

    fn sin_cos(&self) -> (f32, f32) {
        finite(self.t.rotation, 0.0).to_radians().sin_cos()
    }

    /// Whether it stands straight (snapping of sides is only for those).
    pub fn upright(&self) -> bool {
        finite(self.t.rotation, 0.0).rem_euclid(360.0).abs() < 1e-3
    }

    /// The point scale and rotation turn about: the middle of the uncropped
    /// picture, moved by the position.
    pub fn origin(&self) -> Pos2 {
        pos2(
            self.display.x * (0.5 + finite(self.t.x, 0.0)),
            self.display.y * (0.5 + finite(self.t.y, 0.0)),
        )
    }

    /// The cropped picture about its origin, unscaled and unturned.
    pub fn local(&self) -> Rect {
        let [cl, ct, cr, cb] = sane_crop(&self.t);
        let (fw, fh) = (self.fitted.x, self.fitted.y);
        Rect::from_min_max(
            pos2(-fw / 2.0 + fw * cl, -fh / 2.0 + fh * ct),
            pos2(fw / 2.0 - fw * cr, fh / 2.0 - fh * cb),
        )
    }

    /// A local vector, scaled and turned.
    fn turn(&self, l: Vec2) -> Vec2 {
        let s = self.scale();
        let (sn, cs) = self.sin_cos();
        let (u, v) = (l.x * s.x, l.y * s.y);
        vec2(cs * u - sn * v, sn * u + cs * v)
    }

    /// A display vector, turned back (still scaled).
    fn unturn(&self, d: Vec2) -> Vec2 {
        let (sn, cs) = self.sin_cos();
        vec2(cs * d.x + sn * d.y, -sn * d.x + cs * d.y)
    }

    /// A local point on the display.
    pub fn at(&self, l: Pos2) -> Pos2 {
        self.origin() + self.turn(l.to_vec2())
    }

    /// A display point in local terms.
    pub fn back(&self, p: Pos2) -> Pos2 {
        let d = self.unturn(p - self.origin());
        let s = self.scale();
        pos2(d.x / s.x, d.y / s.y)
    }

    /// The local point of a side (its middle for an edge, (0, 0) the centre).
    pub fn side_local(&self, side: Side) -> Pos2 {
        let r = self.local();
        let pick = |k: i8, lo: f32, hi: f32| match k {
            -1 => lo,
            1 => hi,
            _ => (lo + hi) / 2.0,
        };
        pos2(
            pick(side.0, r.min.x, r.max.x),
            pick(side.1, r.min.y, r.max.y),
        )
    }

    /// Top-left, top-right, bottom-right, bottom-left (of the picture's own
    /// sides: a mirrored picture has them the other way round).
    pub fn corners(&self) -> [Pos2; 4] {
        [(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|s| self.at(self.side_local(s)))
    }

    pub fn centre(&self) -> Pos2 {
        self.at(self.side_local((0, 0)))
    }

    pub fn contains(&self, p: Pos2) -> bool {
        self.local().contains(self.back(p))
    }

    /// The upright box round it.
    pub fn bounds(&self) -> Rect {
        let c = self.corners();
        let mut r = Rect::from_min_max(c[0], c[0]);
        for p in &c[1..] {
            r.extend_with(*p);
        }
        r
    }
}

/// The place `l` (local) ends at, keeping `anchor` (local) where it is, for
/// scale `s`: the transform with that scale and the position that keeps it.
fn anchored(p: &Placed, anchor: Pos2, s: Vec2) -> LayerTransform {
    let f = p.at(anchor);
    let mut q = *p;
    q.t.scale_x = s.x;
    q.t.scale_y = s.y;
    let o = f - q.turn(anchor.to_vec2());
    let mut t = q.t;
    t.x = o.x / p.display.x - 0.5;
    t.y = o.y / p.display.y - 0.5;
    t
}

/// A scale kept on the side of 0 it was on, at least `LEAST_SCALE` from it.
fn keep_sign(v: f32, was: f32) -> f32 {
    let sign = if was < 0.0 { -1.0 } else { 1.0 };
    let v = finite(v, was) * sign;
    sign * v.max(LEAST_SCALE)
}

/// A transform fit to write: numbers, and within reach (a pin whose
/// mapping runs off to infinity near its horizon can't throw a picture there).
pub(crate) fn sane_transform(t: &LayerTransform) -> bool {
    let ok = |v: f32, most: f32| v.is_finite() && v.abs() <= most;
    ok(t.x, 100.0)
        && ok(t.y, 100.0)
        && ok(t.scale_x, 1000.0)
        && ok(t.scale_y, 1000.0)
        && ok(t.rotation, 1e6)
        && t.crop.iter().all(|c| ok(*c, 1.0))
}

/// Whether two transforms put a picture in the same place. A value that
/// isn't a number can't be compared (the engine draws it as something else),
/// so it never makes a picture look held.
pub(crate) fn same_place(a: &LayerTransform, b: &LayerTransform) -> bool {
    let eq = |x: f32, y: f32| x == y || !x.is_finite() || !y.is_finite() || (x - y).abs() < 1e-6;
    eq(a.x, b.x)
        && eq(a.y, b.y)
        && eq(a.scale_x, b.scale_x)
        && eq(a.scale_y, b.scale_y)
        && eq(a.rotation, b.rotation)
        && a.crop.iter().zip(&b.crop).all(|(x, y)| eq(*x, *y))
}

/// A drag under way: the picture as it was and where it was taken (display pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Start {
    pub placed: Placed,
    pub grab: Pos2,
}

/// Moved by the pointer's travel.
pub(crate) fn moved(s: &Start, p: Pos2) -> LayerTransform {
    let mut t = s.placed.t;
    let d = p - s.grab;
    t.x = finite(t.x, 0.0) + d.x / s.placed.display.x;
    t.y = finite(t.y, 0.0) + d.y / s.placed.display.y;
    t
}

/// The scale a side dragged to `p` asks for, keeping the opposite side
/// where it is; on a corner with `keep_aspect`, the picture's shape too.
fn scale_for(s: &Start, side: Side, p: Pos2, keep_aspect: bool) -> Vec2 {
    let pl = &s.placed;
    let b = pl.side_local(side);
    let a = pl.side_local((-side.0, -side.1));
    let moved_to = pl.at(b) + (p - s.grab);
    let d = pl.unturn(moved_to - pl.at(a));
    let s0 = pl.scale();
    let (wx, wy) = (b.x - a.x, b.y - a.y);
    let mut sc = s0;
    if side.0 != 0 && wx.abs() > 1e-3 {
        sc.x = d.x / wx;
    }
    if side.1 != 0 && wy.abs() > 1e-3 {
        sc.y = d.y / wy;
    }
    if keep_aspect && side.0 != 0 && side.1 != 0 {
        let d0 = vec2(s0.x * wx, s0.y * wy);
        let len = d0.length_sq();
        if len > 1e-6 {
            let k = d.dot(d0) / len;
            let k = finite(k, 1.0).max(LEAST_SCALE / s0.x.abs().min(s0.y.abs()).max(1e-4));
            sc = s0 * k;
        }
    }
    vec2(keep_sign(sc.x, s0.x), keep_sign(sc.y, s0.y))
}

/// Scaled by a side dragged to `p` (a corner keeps the shape with
/// `keep_aspect`; an edge scales one way).
#[cfg(test)]
pub(crate) fn scaled(s: &Start, side: Side, p: Pos2, keep_aspect: bool) -> LayerTransform {
    let a = s.placed.side_local((-side.0, -side.1));
    anchored(&s.placed, a, scale_for(s, side, p, keep_aspect))
}

/// Cropped by a side dragged to `p`: the picture stays, the side moves in or
/// out (never past the other side, never out past the picture's own edge).
pub(crate) fn cropped(s: &Start, side: Side, p: Pos2) -> LayerTransform {
    let pl = &s.placed;
    let d = pl.unturn(p - s.grab);
    let sc = pl.scale();
    let b = pl.side_local(side);
    let to = pos2(b.x + d.x / sc.x, b.y + d.y / sc.y);
    crop_to(pl, side, to)
}

/// The crop that puts `side`'s edge(s) at the local point `to`.
fn crop_to(pl: &Placed, side: Side, to: Pos2) -> LayerTransform {
    let mut t = pl.t;
    let [cl, ct, cr, cb] = sane_crop(&t);
    let (fw, fh) = (pl.fitted.x.max(1e-3), pl.fitted.y.max(1e-3));
    let mut c = [cl, ct, cr, cb];
    match side.0 {
        -1 => c[0] = within((to.x + fw / 2.0) / fw, 0.0, SIDE_CROP.min(MOST_CROP - cr)),
        1 => c[2] = within((fw / 2.0 - to.x) / fw, 0.0, SIDE_CROP.min(MOST_CROP - cl)),
        _ => {}
    }
    match side.1 {
        -1 => c[1] = within((to.y + fh / 2.0) / fh, 0.0, SIDE_CROP.min(MOST_CROP - cb)),
        1 => c[3] = within((fh / 2.0 - to.y) / fh, 0.0, SIDE_CROP.min(MOST_CROP - ct)),
        _ => {}
    }
    t.crop = c;
    t
}

/// Turned by the pointer's travel round the centre; `step` (Shift) keeps it
/// to whole steps, `snap` pulls it to the nearest quarter turn within 4°.
pub(crate) fn rotated(s: &Start, p: Pos2, step: Option<f32>, snap: bool) -> LayerTransform {
    let pl = &s.placed;
    let c = pl.centre();
    let angle = |q: Pos2| (q.y - c.y).atan2(q.x - c.x).to_degrees();
    let mut turn = angle(p) - angle(s.grab);
    if turn > 180.0 {
        turn -= 360.0;
    } else if turn <= -180.0 {
        turn += 360.0;
    }
    let mut r = finite(pl.t.rotation, 0.0) + finite(turn, 0.0);
    if let Some(step) = step.filter(|s| *s > 0.0) {
        r = (r / step).round() * step;
    } else if snap {
        let quarter = (r / 90.0).round() * 90.0;
        if (r - quarter).abs() < 4.0 {
            r = quarter;
        }
    }
    // (A huge turn from a file is brought round in one step: subtracting
    // 360 at a time would never get there.)
    if !(-360.0..=360.0).contains(&r) {
        r = r.rem_euclid(360.0);
    }
    // About the centre of the picture as cropped: turning moves the origin
    // so that the picture's middle stays put.
    let mut q = *pl;
    q.t.rotation = r;
    let keep = pl.side_local((0, 0));
    let o = c - q.turn(keep.to_vec2());
    q.t.x = o.x / pl.display.x - 0.5;
    q.t.y = o.y / pl.display.y - 0.5;
    q.t
}

/// The nearest of `values` to one of `targets` within `reach`: how far to
/// shift to meet it, and the target met.
pub(crate) fn snap(values: &[f32], targets: &[f32], reach: f32) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    for v in values {
        for t in targets {
            let d = t - v;
            if d.is_finite() && d.abs() <= reach && best.is_none_or(|(b, _)| d.abs() < b.abs()) {
                best = Some((d, *t));
            }
        }
    }
    best
}

/// Lines a picture can snap to, across (x) and down (y): the display's edges
/// and middle, and each of `others`' edges and middle.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Targets {
    pub x: Vec<f32>,
    pub y: Vec<f32>,
}

impl Targets {
    pub fn new(display: Vec2, others: &[Rect]) -> Targets {
        let mut t = Targets {
            x: vec![0.0, display.x / 2.0, display.x],
            y: vec![0.0, display.y / 2.0, display.y],
        };
        for r in others {
            t.x.extend([r.min.x, r.center().x, r.max.x]);
            t.y.extend([r.min.y, r.center().y, r.max.y]);
        }
        t
    }
}

/// The guide lines drawn while a drag is snapped: an x across, a y down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Guides {
    pub x: Option<f32>,
    pub y: Option<f32>,
}

/// A move, snapped: the box's edges or middle to the nearest line in reach.
pub(crate) fn snapped_move(
    s: &Start,
    p: Pos2,
    targets: &Targets,
    reach: f32,
) -> (LayerTransform, Guides) {
    let t = moved(s, p);
    let b = Placed { t, ..s.placed }.bounds();
    let mut g = Guides::default();
    let mut out = t;
    if let Some((d, at)) = snap(&[b.min.x, b.center().x, b.max.x], &targets.x, reach) {
        out.x += d / s.placed.display.x;
        g.x = Some(at);
    }
    if let Some((d, at)) = snap(&[b.min.y, b.center().y, b.max.y], &targets.y, reach) {
        out.y += d / s.placed.display.y;
        g.y = Some(at);
    }
    (out, g)
}

/// A scale, snapped (upright pictures only): the side being dragged to the
/// nearest line in reach; a corner keeping its shape meets the nearer one.
pub(crate) fn snapped_scale(
    s: &Start,
    side: Side,
    p: Pos2,
    keep_aspect: bool,
    targets: &Targets,
    reach: f32,
) -> (LayerTransform, Guides) {
    let pl = &s.placed;
    let sc = scale_for(s, side, p, keep_aspect);
    let a = pl.side_local((-side.0, -side.1));
    let b = pl.side_local(side);
    let plain = anchored(pl, a, sc);
    if !pl.upright() {
        return (plain, Guides::default());
    }
    let f = pl.at(a);
    let now = Placed { t: plain, ..*pl }.at(b);
    let hit_x = (side.0 != 0)
        .then(|| snap(&[now.x], &targets.x, reach))
        .flatten();
    let hit_y = (side.1 != 0)
        .then(|| snap(&[now.y], &targets.y, reach))
        .flatten();
    let s0 = pl.scale();
    let (wx, wy) = (b.x - a.x, b.y - a.y);
    let mut g = Guides::default();
    let mut out = sc;
    let corner = keep_aspect && side.0 != 0 && side.1 != 0;
    if corner {
        // The nearer of the two, the other following the shape.
        let use_x = match (hit_x, hit_y) {
            (Some((dx, _)), Some((dy, _))) => dx.abs() <= dy.abs(),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => return (plain, g),
        };
        let k = if use_x {
            let (_, at) = hit_x.unwrap_or_default();
            g.x = Some(at);
            (at - f.x) / (s0.x * wx)
        } else {
            let (_, at) = hit_y.unwrap_or_default();
            g.y = Some(at);
            (at - f.y) / (s0.y * wy)
        };
        if k.is_finite() && k > 0.0 {
            out = vec2(keep_sign(s0.x * k, s0.x), keep_sign(s0.y * k, s0.y));
        } else {
            return (plain, Guides::default());
        }
    } else {
        if let Some((_, at)) = hit_x
            && wx.abs() > 1e-3
        {
            out.x = keep_sign((at - f.x) / wx, s0.x);
            g.x = Some(at);
        }
        if let Some((_, at)) = hit_y
            && wy.abs() > 1e-3
        {
            out.y = keep_sign((at - f.y) / wy, s0.y);
            g.y = Some(at);
        }
    }
    (anchored(pl, a, out), g)
}

/// A crop, snapped (upright pictures only): the side being cut to the
/// nearest line in reach.
pub(crate) fn snapped_crop(
    s: &Start,
    side: Side,
    p: Pos2,
    targets: &Targets,
    reach: f32,
) -> (LayerTransform, Guides) {
    let pl = &s.placed;
    let plain = cropped(s, side, p);
    if !pl.upright() {
        return (plain, Guides::default());
    }
    let now = Placed { t: plain, ..*pl }.at(Placed { t: plain, ..*pl }.side_local(side));
    let mut g = Guides::default();
    let sc = pl.scale();
    let o = pl.origin();
    let mut to = Placed { t: plain, ..*pl }.side_local(side);
    if side.0 != 0
        && let Some((_, at)) = snap(&[now.x], &targets.x, reach)
    {
        to.x = (at - o.x) / sc.x;
        g.x = Some(at);
    }
    if side.1 != 0
        && let Some((_, at)) = snap(&[now.y], &targets.y, reach)
    {
        to.y = (at - o.y) / sc.y;
        g.y = Some(at);
    }
    if g == Guides::default() {
        return (plain, g);
    }
    let t = crop_to(&Placed { t: plain, ..*pl }, side, to);
    // Cut short of the line by the crop's limit: no guide says it met it.
    let after = Placed { t, ..*pl };
    let edge = after.at(after.side_local(side));
    if g.x.is_some_and(|x| (edge.x - x).abs() > 0.5) {
        g.x = None;
    }
    if g.y.is_some_and(|y| (edge.y - y).abs() > 0.5) {
        g.y = None;
    }
    (t, g)
}

/// The readout while dragging: where the picture's box is and how big, in
/// display pixels (its top-left as if it weren't turned), with its turn and
/// crop when it has them.
pub(crate) fn readout(pl: &Placed) -> String {
    let r = pl.local();
    let s = pl.scale();
    let o = pl.origin();
    let (x0, x1) = (o.x + s.x * r.min.x, o.x + s.x * r.max.x);
    let (y0, y1) = (o.y + s.y * r.min.y, o.y + s.y * r.max.y);
    let mut out = format!(
        "X {:.0}  Y {:.0}  W {:.0}  H {:.0}",
        x0.min(x1),
        y0.min(y1),
        (x1 - x0).abs(),
        (y1 - y0).abs()
    );
    let rot = finite(pl.t.rotation, 0.0);
    if rot.abs() > 1e-3 {
        out.push_str(&format!("  {rot:.1}°"));
    }
    let c = sane_crop(&pl.t);
    if c.iter().any(|v| *v > 0.0) {
        let (w, h) = (pl.fitted.x * s.x.abs(), pl.fitted.y * s.y.abs());
        out.push_str(&format!(
            "  Crop L {:.0} T {:.0} R {:.0} B {:.0}",
            c[0] * w,
            c[1] * h,
            c[2] * w,
            c[3] * h
        ));
    }
    out
}

/// Between the preview (screen points) and the display's pixels: the
/// picture's rect on screen, and the display's corner pin (or the part of a
/// bigger picture it shows), which the preview draws through.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewMap {
    pub rect: Rect,
    pub display: Vec2,
    warp: Homography,
    back: Homography,
}

impl ViewMap {
    /// None when the warp can't be undone (a corner pin folded flat).
    pub fn new(rect: Rect, display: (u32, u32), warp: Homography) -> Option<ViewMap> {
        let m = |r: usize| [warp[r][0] as f64, warp[r][1] as f64, warp[r][2] as f64];
        let inv = crate::calib::linalg::inverse(&[m(0), m(1), m(2)])?;
        let row = |r: usize| [inv[r][0] as f32, inv[r][1] as f32, inv[r][2] as f32, 0.0];
        (rect.width() > 0.0 && rect.height() > 0.0).then_some(ViewMap {
            rect,
            display: vec2(display.0.max(1) as f32, display.1.max(1) as f32),
            warp,
            back: [row(0), row(1), row(2)],
        })
    }

    pub fn to_view(self, p: Pos2) -> Pos2 {
        let [u, v] = crate::gpu::project(&self.warp, p.x / self.display.x, p.y / self.display.y);
        self.rect.min + vec2(u * self.rect.width(), v * self.rect.height())
    }

    pub fn to_display(self, q: Pos2) -> Pos2 {
        let u = (q.x - self.rect.min.x) / self.rect.width();
        let v = (q.y - self.rect.min.y) / self.rect.height();
        let [x, y] = crate::gpu::project(&self.back, u, v);
        pos2(x * self.display.x, y * self.display.y)
    }

    /// Display pixels to a screen point (near enough for reaches).
    pub fn px_per_point(&self) -> f32 {
        self.display.x / self.rect.width().max(1e-3)
    }
}

/// A preview's zoom and pan (per preview, not saved).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    pub zoom: f32,
    /// The picture's centre from where it is when fitted, in points.
    pub pan: Vec2,
}

impl Default for View {
    fn default() -> Self {
        View {
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }
}

impl View {
    pub fn is_fit(&self) -> bool {
        *self == View::default()
    }

    /// The picture's rect, fitted to `fit` at zoom 1, never zoomed past
    /// `most` (`most_zoom`: a preview grown, or moved to a sharper screen,
    /// since it was zoomed).
    pub fn rect(&self, fit: Rect, most: f32) -> Rect {
        let zoom = within(self.zoom, LEAST_ZOOM, most.max(LEAST_ZOOM));
        let k = zoom / self.zoom.max(1e-6);
        Rect::from_center_size(fit.center() + self.pan * k, fit.size() * zoom)
    }

    /// Zoomed by `factor` about `at`, which stays over the same spot of the
    /// picture (unless the zoom's limits stop it).
    pub fn zoom_at(self, fit: Rect, at: Pos2, factor: f32, most: f32) -> View {
        let z = within(
            self.zoom * finite(factor, 1.0),
            LEAST_ZOOM,
            most.max(LEAST_ZOOM),
        );
        let c = fit.center() + self.pan;
        let k = z / self.zoom.max(1e-6);
        let c2 = at - (at - c) * k;
        View {
            zoom: z,
            pan: c2 - fit.center(),
        }
        .kept(fit)
    }

    pub fn panned(self, by: Vec2, fit: Rect) -> View {
        View {
            pan: self.pan + by,
            ..self
        }
        .kept(fit)
    }

    /// The picture always over the middle of the preview; fitted (or
    /// smaller), it stays in the middle: nothing to pan. A zoom that comes
    /// back to within 1 % of fitted is fitted.
    fn kept(self, fit: Rect) -> View {
        let zoom = if (self.zoom - 1.0).abs() < 0.01 {
            1.0
        } else {
            self.zoom
        };
        if zoom <= 1.0 {
            return View {
                zoom,
                pan: Vec2::ZERO,
            };
        }
        let half = fit.size() * zoom / 2.0;
        View {
            zoom,
            pan: vec2(
                within(self.pan.x, -half.x, half.x),
                within(self.pan.y, -half.y, half.y),
            ),
        }
    }
}

/// The most a preview of `fit` may be zoomed: `MOST_ZOOM`, less where the
/// picture would be drawn more than `MOST_ZOOMED_PX` across.
pub(crate) fn most_zoom(fit: Rect, pixels_per_point: f32) -> f32 {
    let side = fit.width().max(fit.height()) * pixels_per_point.max(0.1);
    within(MOST_ZOOMED_PX / side.max(1.0), 1.0, MOST_ZOOM)
}

/// The grip nearest `p` within `reach` among `points` (in order: the first
/// of equals wins), else a move if `inside`.
pub(crate) fn grip_at(points: &[(Grip, Pos2)], inside: bool, p: Pos2, reach: f32) -> Option<Grip> {
    let mut best: Option<(Grip, f32)> = None;
    for (g, at) in points {
        let d = at.distance(p);
        if d <= reach && best.is_none_or(|(_, b)| d < b) {
            best = Some((*g, d));
        }
    }
    best.map(|(g, _)| g).or(inside.then_some(Grip::Move))
}

// ----- What is on the displays ----------------------------------------------------

/// A cue with a picture, as gathered at the start of a frame (`gather`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Seen {
    pub id: CueId,
    /// The displays it is on: playing there, or (not playing) would be.
    pub displays: Vec<OutputId>,
    /// Its picture's size (None: its home display's, a text's or shape's).
    pub source: Option<(u32, u32)>,
    /// Where it is up, and its place in the stack there (higher on top).
    pub up: Vec<(OutputId, usize)>,
    pub selected: bool,
    /// Its position, scale or turn has keyframes (they lead while it plays).
    pub moving: bool,
    /// How it is fitted: as drawn when up (a text, shape or card is
    /// stretched), else as it will be; None: its stored fit.
    pub fit: Option<Fit>,
    /// Up, but not where its stored geometry puts it: a fade cue, an outside
    /// value or keyframes hold it now.
    pub held: bool,
    /// Its shape mask (`show::masks`), drawn and dragged on a selected
    /// picture: its middle moves it, its corner sizes it.
    pub mask: Option<crate::show::MaskShape>,
}

/// Where a picture's shape mask is, in the picture's local terms (`Placed::
/// local`'s): its middle and half its size (the compositor's sums:
/// `layer_mix::MixUniform::of`).
pub(crate) fn mask_local(pl: &Placed, m: &crate::show::MaskShape) -> (Pos2, Vec2) {
    let [x, y, w, h, _] = m.safe();
    let (fw, fh) = (pl.fitted.x, pl.fitted.y);
    (pos2(x * fw, y * fh), vec2(w / 2.0 * fw, h / 2.0 * fh))
}

/// The mask's outline on the display: a rectangle's four corners, or an
/// ellipse as 48 points.
pub(crate) fn mask_outline(pl: &Placed, m: &crate::show::MaskShape) -> Vec<Pos2> {
    let (c, r) = mask_local(pl, m);
    match m.kind {
        crate::show::MaskKind::Rectangle => [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .iter()
            .map(|(sx, sy)| pl.at(c + vec2(sx * r.x, sy * r.y)))
            .collect(),
        _ => (0..48)
            .map(|i| {
                let a = i as f32 / 48.0 * std::f32::consts::TAU;
                pl.at(c + vec2(a.cos() * r.x, a.sin() * r.y))
            })
            .collect(),
    }
}

/// The mask's handles on the display: its middle, and the corner of its box
/// (bottom right, as the picture's own sides go).
pub(crate) fn mask_grips(pl: &Placed, m: &crate::show::MaskShape) -> [Pos2; 2] {
    let (c, r) = mask_local(pl, m);
    [pl.at(c), pl.at(c + r)]
}

/// The mask after a drag of its middle (`corner` false: moved by the
/// pointer's travel) or its corner (sized about its middle to the pointer),
/// from `grab` to `at` (display points), kept to what is drawn.
pub(crate) fn mask_dragged(
    start: &crate::show::MaskShape,
    pl: &Placed,
    corner: bool,
    grab: Pos2,
    at: Pos2,
) -> crate::show::MaskShape {
    let (fw, fh) = (pl.fitted.x.max(1e-3), pl.fitted.y.max(1e-3));
    let mut m = start.clone();
    if corner {
        let (c, _) = mask_local(pl, start);
        let d = pl.back(at) - c;
        m.width = 2.0 * d.x.abs() / fw;
        m.height = 2.0 * d.y.abs() / fh;
    } else {
        let d = pl.back(at) - pl.back(grab);
        m.x = start.x + d.x / fw;
        m.y = start.y + d.y / fh;
    }
    let [x, y, w, h, f] = m.safe();
    (m.x, m.y, m.width, m.height, m.feather) = (x, y, w, h, f);
    m
}

/// A drag on a preview.
#[derive(Clone, Debug)]
struct Drag {
    host: u8,
    display: OutputId,
    what: DragWhat,
    /// The show it began in (`UiState::show_epoch`): another show ends it.
    epoch: u64,
    /// Main frames in a row its preview wasn't drawn in.
    missed: u8,
}

#[derive(Clone, Debug)]
enum DragWhat {
    /// The pictures (`cue`, the one taken, first) with their starts.
    Pictures {
        grip: Grip,
        crop: bool,
        starts: Vec<(CueId, Start)>,
        /// Where it was pressed (screen): a click that hardly moves moves nothing.
        from: Pos2,
        /// It has gone past `CLICK_SLOP`: from then on it follows the
        /// pointer, back near where it began too.
        moved: bool,
        /// The one taken was held elsewhere when pressed (the readout says so).
        held: bool,
    },
    /// The view, from where the pointer was (`moved` as above).
    Pan { last: Pos2, from: Pos2, moved: bool },
    /// A picture's shape mask: its middle, or its corner (`corner`).
    Mask {
        cue: CueId,
        corner: bool,
        start: crate::show::MaskShape,
        placed: Placed,
        /// Where it was taken (display).
        grab: Pos2,
        from: Pos2,
        moved: bool,
    },
}

/// Everything the previews keep for arranging pictures.
#[derive(Default)]
pub struct PreviewEdit {
    pub(crate) seen: Vec<Seen>,
    views: std::collections::HashMap<u8, View>,
    drag: Option<Drag>,
    /// The preview clicked last: the arrow keys nudge its pictures.
    pub(crate) focus: Option<u8>,
    /// When each preview was last drawn (in any window, so not egui's own
    /// time): the arrows stop nudging for one that has gone out of sight.
    drawn_at: std::collections::HashMap<u8, std::time::Instant>,
    /// The previews drawn since the last `gather`.
    drawn_since: Vec<u8>,
    /// A press this frame landed on a preview (`end_frame`).
    pressed_on: bool,
    /// The cue a click on a picture selected (`take_actions`): that
    /// selection keeps the arrows on the preview, any other gives them back.
    from_pick: Option<CueId>,
    /// A picture clicked: select its cue (`take_actions`).
    pick: Option<CueId>,
    /// A drag just ended: the undo history closes it (`take_done`).
    done: bool,
    /// The snap lines and readout of the drag under way (drawn by its preview).
    guides: Guides,
    pub(crate) readout: Option<String>,
}

impl PreviewEdit {
    pub fn dragging(&self) -> bool {
        matches!(
            &self.drag,
            Some(Drag {
                what: DragWhat::Pictures { .. } | DragWhat::Mask { .. },
                ..
            })
        )
    }

    pub(crate) fn view(&self, host: u8) -> View {
        self.views.get(&host).copied().unwrap_or_default()
    }

    /// Let go of closed previews' zoom.
    pub(crate) fn retain_hosts(&mut self, kept: impl Fn(u8) -> bool) {
        self.views.retain(|h, _| kept(*h));
        self.drawn_at.retain(|h, _| kept(*h));
        if self.drag.as_ref().is_some_and(|g| !kept(g.host)) {
            self.end_drag();
        }
        if self.focus.is_some_and(|h| !kept(h)) {
            self.focus = None;
        }
    }

    /// Let go of the drag under way (a pictures' drag closes its step).
    fn end_drag(&mut self) {
        if self.dragging() {
            self.done = true;
        }
        self.drag = None;
        self.guides = Guides::default();
        self.readout = None;
    }

    /// A drag that ended since the last call (the history closes the step).
    pub(crate) fn take_done(&mut self) -> bool {
        std::mem::take(&mut self.done)
    }
}

/// The picture cues that can be arranged: those with a picture (not sound).
pub(crate) fn has_picture(kind: &CueKind) -> bool {
    matches!(
        kind,
        CueKind::Video(_)
            | CueKind::Image(_)
            | CueKind::Text(_)
            | CueKind::Shape(_)
            | CueKind::Shader(_)
            | CueKind::Camera(_)
    )
}

/// Note what is up on each display and what is selected (each frame, before
/// the previews are drawn: they have no engine).
pub(crate) fn gather(show: &Show, engine: &mut Engine, st: &mut UiState) {
    let epoch = st.show_epoch;
    // Is there a preview at all? The new interface always has its Editor
    // picture and Operator view; the classic one, its Preview panes (docked
    // or popped out). Not judged by how long ago one was drawn: a window at
    // rest draws only when something happens.
    let any_preview = st.prefs.new_layout || !st.preview_panes_open.is_empty();
    let pe = &mut st.preview_edit;
    if !any_preview {
        pe.focus = None;
    }
    // A drag whose preview has gone (two main frames without it, and not
    // drawn for `GONE_AFTER`: a pop-out draws between them, and egui may
    // run a pass twice), or that began in another show, is over.
    let now = std::time::Instant::now();
    let drawn = std::mem::take(&mut pe.drawn_since);
    if let Some(g) = &mut pe.drag {
        g.missed = if drawn.contains(&g.host) {
            0
        } else {
            g.missed.saturating_add(1)
        };
        let long_gone = pe
            .drawn_at
            .get(&g.host)
            .is_none_or(|t| now.saturating_duration_since(*t) >= GONE_AFTER);
        if g.epoch != epoch || (g.missed >= 2 && long_gone) {
            pe.end_drag();
        }
    }
    // Nothing to arrange in Show mode, nor with no preview.
    if st.show_mode || !any_preview {
        pe.seen.clear();
        return;
    }
    // The pictures being dragged: their live geometry lags the stored one by
    // an engine tick, which isn't something else holding them.
    let dragged: Vec<CueId> = match &pe.drag {
        Some(Drag {
            what: DragWhat::Pictures { starts, .. },
            ..
        }) => starts.iter().map(|(id, _)| *id).collect(),
        _ => Vec::new(),
    };
    let selected = st.selection(show);
    let mut seen: Vec<Seen> = Vec::new();
    for o in &show.outputs {
        for (place, l) in engine.layers(o.id).iter().enumerate() {
            let Some(a) = engine.active.iter().find(|a| a.instance == l.instance) else {
                continue;
            };
            let source = match &l.source {
                LayerSource::Video(v) => Some((v.width, v.height)),
                LayerSource::Image(img, _) => Some((img.width, img.height)),
                LayerSource::Shader(_) => None,
                LayerSource::Solid(_) => continue,
            };
            let id = a.cue_id;
            let Some(cue) = show.cue(id).filter(|c| has_picture(&c.kind)) else {
                continue;
            };
            let stored = cue.kind.media().map(|m| m.transform);
            let held =
                !dragged.contains(&id) && stored.is_some_and(|t| !same_place(&t, &l.transform));
            // A text or shape is drawn at its home display's size.
            let source = match cue.kind {
                CueKind::Text(_) | CueKind::Shape(_) => None,
                _ => source,
            };
            match seen.iter_mut().find(|s| s.id == id) {
                Some(s) => s.up.push((o.id, place)),
                None => seen.push(Seen {
                    id,
                    displays: Vec::new(),
                    source,
                    up: vec![(o.id, place)],
                    selected: false,
                    moving: false,
                    fit: Some(l.fit),
                    held,
                    mask: None,
                }),
            }
        }
    }
    for id in &selected {
        if seen.iter().any(|s| s.id == *id) {
            continue;
        }
        let Some(cue) = show.cue(*id).filter(|c| has_picture(&c.kind)) else {
            continue;
        };
        let source = match &cue.kind {
            CueKind::Video(m) | CueKind::Image(m) => match engine.media_probe(m) {
                crate::media::ProbeState::Ready(info) => info.video.map(|v| (v.width, v.height)),
                _ => None,
            },
            CueKind::Camera(c) if c.width > 0 && c.height > 0 => Some((c.width, c.height)),
            _ => None,
        };
        // A text or shape is drawn at its home display's size and stretched
        // over each display (`Engine`'s `Fit::Stretch`).
        let fit = matches!(cue.kind, CueKind::Text(_) | CueKind::Shape(_)).then_some(Fit::Stretch);
        seen.push(Seen {
            id: *id,
            displays: Vec::new(),
            source,
            up: Vec::new(),
            selected: false,
            moving: false,
            fit,
            held: false,
            mask: None,
        });
    }
    for s in &mut seen {
        s.selected = selected.contains(&s.id);
        if let Some(m) = show.cue(s.id).and_then(|c| c.kind.media()) {
            s.displays = m.displays(show);
            s.mask = m.mask.shape.clone().filter(|s| s.draws());
            s.moving = m.motion.x.is_some()
                || m.motion.y.is_some()
                || m.motion.scale_x.is_some()
                || m.motion.scale_y.is_some()
                || m.motion.rotation.is_some();
        }
    }
    st.preview_edit.seen = seen;
}

/// The actions the previews asked for this frame (a picture clicked selects its cue).
pub(crate) fn take_actions(st: &mut UiState, actions: &mut Vec<super::Action>) {
    if let Some(id) = st.preview_edit.pick.take()
        && st.selected != Some(id)
    {
        st.preview_edit.from_pick = Some(id);
        actions.push(super::Action::Select(id));
    }
}

/// A cue is selected (`Action::Select`): by a click on its picture, the
/// arrows stay with the preview; any other way, they go back to the list.
pub(crate) fn selected(st: &mut UiState, id: CueId) {
    if st.preview_edit.from_pick.take() != Some(id) {
        st.preview_edit.focus = None;
    }
}

/// Before a window's actions are applied: whether a picture drag goes on
/// through them (its step is kept whole: a GO doesn't split it). An action
/// that edits the show ends the drag first, its own step after the drag's.
pub(crate) fn before_actions(
    show: &Show,
    st: &mut UiState,
    actions: &[super::Action],
    now: f64,
) -> bool {
    if !st.preview_edit.dragging() {
        return false;
    }
    if !actions.iter().any(|a| a.edits_the_show()) {
        return true;
    }
    st.preview_edit.end_drag();
    st.preview_edit.done = false;
    if let Ok(json) = serde_json::to_string(show) {
        st.history.observe(&json, now);
    }
    st.history.end_burst();
    false
}

/// After a window's panes (`draw`, `draw_popout`): a press in it that no
/// preview took gives the arrows back to the cue list.
pub(crate) fn end_frame(ctx: &egui::Context, st: &mut UiState) {
    let pressed = ctx.input(|i| i.pointer.any_pressed());
    if pressed && !st.preview_edit.pressed_on {
        st.preview_edit.focus = None;
    }
    st.preview_edit.pressed_on = false;
}

/// Whether the arrow keys nudge pictures now: a preview was clicked last, not
/// in Show mode, and a picture cue is selected.
pub(crate) fn nudges(show: &Show, st: &UiState) -> bool {
    st.preview_edit.focus.is_some()
        && may_edit(st)
        && st
            .selection(show)
            .iter()
            .any(|id| show.cue(*id).is_some_and(|c| has_picture(&c.kind)))
}

/// Whether pictures may be arranged here: not in Show mode, a test or on a
/// computer that follows another.
pub(crate) fn may_edit(st: &UiState) -> bool {
    !st.show_mode && !st.test_locked && !super::network::locked(st)
}

/// Move the selected pictures by `d` display pixels (the arrow keys).
pub(crate) fn nudge(show: &mut Show, st: &UiState, d: Vec2) {
    let sizes: Vec<(OutputId, (u32, u32))> =
        st.previews.iter().map(|p| (p.id, p.picture)).collect();
    for id in st.selection(show) {
        let Some(cue) = show.cue(id) else { continue };
        if !has_picture(&cue.kind) {
            continue;
        }
        let home = cue
            .kind
            .media()
            .and_then(|m| m.displays(show).first().copied());
        let size = home
            .and_then(|h| sizes.iter().find(|(o, _)| *o == h).map(|(_, s)| *s))
            .unwrap_or((1920, 1080));
        if let Some(m) = show
            .cues
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.kind.media_mut())
        {
            m.transform.x = finite(m.transform.x, 0.0) + d.x / size.0.max(1) as f32;
            m.transform.y = finite(m.transform.y, 0.0) + d.y / size.1.max(1) as f32;
        }
    }
}

// ----- On a preview -------------------------------------------------------------

/// The rect the picture of host `host` is drawn in: `fit` zoomed and panned
/// (fitted in Show mode).
pub(crate) fn picture_rect(st: &UiState, host: u8, fit: Rect, pixels_per_point: f32) -> Rect {
    if st.show_mode {
        return fit;
    }
    st.preview_edit
        .view(host)
        .rect(fit, most_zoom(fit, pixels_per_point))
}

/// What a preview passes for its display.
pub(crate) struct OnDisplay {
    pub host: u8,
    pub display: OutputId,
    /// The pixels its layers are laid out on (`PreviewOutput::picture`).
    pub picture: (u32, u32),
    pub warp: Homography,
    /// It is mesh-warped: no handles (they wouldn't lie on the picture).
    pub meshed: bool,
    /// The black bars round the picture: the preview's whole area.
    pub bars: Rect,
    /// The picture fitted, unzoomed.
    pub fit: Rect,
}

/// The cue's placement on `d`, from its stored geometry.
fn placed_on(show: &Show, s: &Seen, d: &OnDisplay, home: (u32, u32)) -> Option<Placed> {
    let m = show.cue(s.id)?.kind.media()?;
    Some(Placed::new(
        s.source.unwrap_or(home),
        d.picture,
        s.fit.unwrap_or(m.fit),
        m.transform,
    ))
}

fn home_size(st: &UiState, show: &Show, s: &Seen) -> (u32, u32) {
    let home = show
        .cue(s.id)
        .and_then(|c| c.kind.media())
        .and_then(|m| m.displays(show).first().copied());
    st.previews
        .iter()
        .find(|p| Some(p.id) == home)
        .map_or((1920, 1080), |p| p.picture)
}

/// Draw the outlines and handles over a preview's picture and take the mouse
/// for them, the zoom and the pan. After the picture is drawn.
pub(crate) fn overlay(ui: &mut Ui, show: &mut Show, st: &mut UiState, d: &OnDisplay) {
    st.preview_edit
        .drawn_at
        .insert(d.host, std::time::Instant::now());
    st.preview_edit.drawn_since.push(d.host);
    let editable = may_edit(st);
    let zoomable = !st.show_mode;
    let view = st.preview_edit.view(d.host);
    let ppp = ui.ctx().pixels_per_point();
    let rect = if zoomable {
        view.rect(d.fit, most_zoom(d.fit, ppp))
    } else {
        d.fit
    };
    let Some(map) = ViewMap::new(rect, d.picture, d.warp) else {
        return;
    };
    #[cfg(test)]
    ui.data_mut(|m| m.insert_temp(super::test_key("preview_edit_rect", d.host), rect));
    let id = ui.id().with(("preview_edit", d.host));
    let area = ui.interact(d.bars, id, Sense::click_and_drag());
    let (pointer, pressed, middle, mods, down, middle_down) = ui.input(|i| {
        (
            i.pointer.interact_pos(),
            i.pointer.primary_pressed(),
            i.pointer.button_pressed(egui::PointerButton::Middle),
            i.modifiers,
            i.pointer.primary_down(),
            i.pointer.middle_down(),
        )
    });
    let over = pointer.is_some_and(|p| d.bars.contains(p)) && ui.rect_contains_pointer(d.bars);
    // A press anywhere else takes the arrow keys away from this preview
    // (one in another window: `end_frame`).
    if (pressed || middle) && !over && st.preview_edit.focus == Some(d.host) {
        st.preview_edit.focus = None;
    }

    // The pictures on this display: those up (bottom to top) and the
    // selected ones that aren't (ghosts, under them).
    let mut here: Vec<(Seen, Placed, Option<usize>)> = Vec::new();
    if !d.meshed {
        for s in &st.preview_edit.seen {
            let up = s.up.iter().find(|(o, _)| *o == d.display).map(|(_, k)| *k);
            if up.is_none() && !(s.selected && s.displays.contains(&d.display)) {
                continue;
            }
            let home = home_size(st, show, s);
            if let Some(p) = placed_on(show, s, d, home) {
                here.push((s.clone(), p, up));
            }
        }
    }
    here.sort_by_key(|(_, _, up)| up.map_or(-1, |k| k as i64));

    // Zoom (the wheel, a pinch) about the pointer.
    if zoomable && over {
        let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = pinch * (scroll * 0.0025).exp();
        if (factor - 1.0).abs() > 1e-4
            && let Some(p) = pointer
        {
            let v = view.zoom_at(d.fit, p, factor, most_zoom(d.fit, ppp));
            st.preview_edit.views.insert(d.host, v);
            ui.input_mut(|i| {
                i.smooth_scroll_delta = Vec2::ZERO;
            });
            ui.ctx().request_repaint();
        }
        let typing = ui.ctx().egui_wants_keyboard_input();
        if !typing && ui.input_mut(|i| super::fresh_key(i, egui::Modifiers::NONE, egui::Key::F)) {
            st.preview_edit.views.remove(&d.host);
        }
    }

    // A press: a handle of a selected picture, a picture, or nothing (a pan).
    let reach = GRIP_REACH;
    let at_press = |here: &[(Seen, Placed, Option<usize>)], p: Pos2| -> Option<(CueId, Grip)> {
        // Handles of the selected pictures, the top one's first.
        for (s, pl, _) in here.iter().rev().filter(|(s, _, _)| s.selected) {
            let pts = grip_points(pl, &map);
            let inside = false;
            if let Some(g) = grip_at(&pts, inside, p, reach) {
                return Some((s.id, g));
            }
        }
        // The picture under the pointer, topmost first.
        here.iter()
            .rev()
            .find(|(_, pl, _)| pl.contains(map.to_display(p)))
            .map(|(s, _, _)| (s.id, Grip::Move))
    };
    // A selected picture's shape mask handles: its middle and corner.
    let mask_at = |here: &[(Seen, Placed, Option<usize>)], p: Pos2| {
        here.iter()
            .rev()
            .filter(|(s, _, _)| s.selected)
            .find_map(|(s, pl, _)| {
                let m = s.mask.as_ref()?;
                let [mid, corner] = mask_grips(pl, m).map(|q| map.to_view(q));
                if corner.distance(p) <= reach {
                    Some((s.id, true, m.clone(), *pl))
                } else if mid.distance(p) <= reach {
                    Some((s.id, false, m.clone(), *pl))
                } else {
                    None
                }
            })
    };
    if (pressed || middle) && over && area.hovered() {
        let p = pointer.unwrap_or_default();
        st.preview_edit.pressed_on = true;
        if zoomable && (pressed || middle) {
            st.preview_edit.focus = Some(d.host);
        }
        // A picture's own handle first (a mask's corner may lie on it),
        // then a mask's handles, then the picture itself.
        let picked = if middle || !editable {
            None
        } else {
            at_press(&here, p)
        };
        let on_handle = picked.is_some_and(|(_, g)| g != Grip::Move);
        let mask_hit = if middle || !editable || on_handle {
            None
        } else {
            mask_at(&here, p)
        };
        let hit = if mask_hit.is_some() { None } else { picked };
        let took_mask = mask_hit.is_some();
        if let Some((cue, corner, start, placed)) = mask_hit {
            st.history.end_burst();
            st.preview_edit.drag = Some(Drag {
                host: d.host,
                display: d.display,
                what: DragWhat::Mask {
                    cue,
                    corner,
                    start,
                    placed,
                    grab: map.to_display(p),
                    from: p,
                    moved: false,
                },
                epoch: st.show_epoch,
                missed: 0,
            });
        }
        match hit {
            Some((cue, grip)) => {
                // What a drag takes: a handle its picture; inside, every
                // selected picture here (or the one clicked, now selected).
                let picked_selected = here.iter().any(|(s, _, _)| s.id == cue && s.selected);
                if !picked_selected {
                    st.preview_edit.pick = Some(cue);
                }
                let grab = map.to_display(p);
                let mut starts: Vec<(CueId, Start)> = Vec::new();
                for (s, pl, _) in &here {
                    let take = s.id == cue || (grip == Grip::Move && picked_selected && s.selected);
                    if take {
                        starts.push((s.id, Start { placed: *pl, grab }));
                    }
                }
                starts.sort_by_key(|(id, _)| *id != cue);
                let crop = mods.alt && matches!(grip, Grip::Side(_));
                // What came before is a step of its own.
                st.history.end_burst();
                st.preview_edit.drag = Some(Drag {
                    host: d.host,
                    display: d.display,
                    what: DragWhat::Pictures {
                        grip,
                        crop,
                        starts,
                        from: p,
                        moved: false,
                        held: here.iter().any(|(s, _, _)| s.id == cue && s.held),
                    },
                    epoch: st.show_epoch,
                    missed: 0,
                });
            }
            None if zoomable && !took_mask => {
                st.preview_edit.drag = Some(Drag {
                    host: d.host,
                    display: d.display,
                    what: DragWhat::Pan {
                        last: p,
                        from: p,
                        moved: false,
                    },
                    epoch: st.show_epoch,
                    missed: 0,
                });
            }
            None => {}
        }
    }

    // A drag begun in another show (one opened since, a pop-out drawn before
    // the main window has noticed) is over.
    if st
        .preview_edit
        .drag
        .as_ref()
        .is_some_and(|g| g.epoch != st.show_epoch)
    {
        st.preview_edit.end_drag();
    }
    // The drag under way (this preview's).
    let mine = st
        .preview_edit
        .drag
        .as_ref()
        .is_some_and(|g| g.host == d.host && g.display == d.display);
    if mine {
        let held = down || middle_down;
        let p = pointer;
        // Past the slop once, it follows from then on.
        if let (Some(g), Some(p)) = (&mut st.preview_edit.drag, p) {
            match &mut g.what {
                DragWhat::Pan { from, moved, .. }
                | DragWhat::Pictures { from, moved, .. }
                | DragWhat::Mask { from, moved, .. } => {
                    *moved |= from.distance(p) > CLICK_SLOP;
                }
            }
        }
        let drag = st.preview_edit.drag.clone();
        if let (Some(drag), Some(p)) = (drag, p) {
            match drag.what {
                DragWhat::Pan { last, moved, .. } => {
                    if moved {
                        let v = st.preview_edit.view(d.host).panned(p - last, d.fit);
                        st.preview_edit.views.insert(d.host, v);
                        if let Some(Drag {
                            what: DragWhat::Pan { last, .. },
                            ..
                        }) = &mut st.preview_edit.drag
                        {
                            *last = p;
                        }
                    }
                }
                DragWhat::Pictures {
                    grip,
                    crop,
                    starts,
                    moved: true,
                    held: held_elsewhere,
                    ..
                } if editable => {
                    let snapping = !(mods.command || mods.ctrl);
                    let at = map.to_display(p);
                    let others: Vec<Rect> = here
                        .iter()
                        .filter(|(s, _, up)| {
                            up.is_some() && !starts.iter().any(|(id, _)| *id == s.id)
                        })
                        .map(|(_, pl, _)| pl.bounds())
                        .collect();
                    let targets = Targets::new(map.display, &others);
                    let reach = if snapping {
                        SNAP_REACH * map.px_per_point()
                    } else {
                        -1.0
                    };
                    let (first, _) = starts[0];
                    let s0 = starts[0].1;
                    let (t, guides) = match grip {
                        Grip::Move => snapped_move(&s0, at, &targets, reach),
                        Grip::Side(side) if crop => snapped_crop(&s0, side, at, &targets, reach),
                        Grip::Side(side) => {
                            let keep = side.0 == 0 || side.1 == 0 || !mods.shift;
                            snapped_scale(&s0, side, at, keep, &targets, reach)
                        }
                        Grip::Rotate => (
                            rotated(&s0, at, mods.shift.then_some(15.0), snapping),
                            Guides::default(),
                        ),
                    };
                    // The others taken along move as far as the first.
                    let shift = vec2(t.x - s0.placed.t.x, t.y - s0.placed.t.y);
                    for (cue, s) in &starts {
                        let new = if *cue == first {
                            t
                        } else {
                            let mut o = s.placed.t;
                            o.x += shift.x;
                            o.y += shift.y;
                            o
                        };
                        if sane_transform(&new)
                            && let Some(m) = show
                                .cues
                                .iter_mut()
                                .find(|c| c.id == *cue)
                                .and_then(|c| c.kind.media_mut())
                            && m.transform != new
                        {
                            m.transform = new;
                        }
                    }
                    st.preview_edit.guides = guides;
                    let now = Placed { t, ..s0.placed };
                    let mut words = readout(&now);
                    if here.iter().any(|(s, _, _)| s.id == first && s.moving) {
                        words.push_str("  (keyframed: the keyframes lead while it plays)");
                    } else if held_elsewhere {
                        words.push_str(
                            "  (a fade or an outside value holds it now: this sets where it \
                             goes back to)",
                        );
                    }
                    st.preview_edit.readout = Some(words);
                    st.json_stale = true;
                }
                DragWhat::Pictures { .. } => {}
                DragWhat::Mask {
                    cue,
                    corner,
                    start,
                    placed,
                    grab,
                    moved: true,
                    ..
                } if editable => {
                    let new = mask_dragged(&start, &placed, corner, grab, map.to_display(p));
                    if let Some(m) = show
                        .cues
                        .iter_mut()
                        .find(|c| c.id == cue)
                        .and_then(|c| c.kind.media_mut())
                        && m.mask.shape.as_ref() != Some(&new)
                    {
                        st.preview_edit.readout = Some(format!(
                            "Mask: middle {:+.1}%, {:+.1}%  size {:.1}% × {:.1}%",
                            new.x * 100.0,
                            new.y * 100.0,
                            new.width * 100.0,
                            new.height * 100.0
                        ));
                        m.mask.shape = Some(new);
                        st.json_stale = true;
                    }
                }
                DragWhat::Mask { .. } => {}
            }
        }
        ui.ctx().request_repaint();
        if !held {
            st.preview_edit.end_drag();
        }
    }

    // Draw: outlines (ghosts dashed), handles on the selected, the guides.
    let painter = ui.painter_at(d.bars);
    let hover = pointer.filter(|_| over && editable && st.preview_edit.drag.is_none());
    let hovered_cue = hover.and_then(|p| at_press(&here, p));
    for (s, pl, up) in &here {
        let pts: Vec<Pos2> = pl.corners().iter().map(|c| map.to_view(*c)).collect();
        let mut ring = pts.clone();
        ring.push(pts[0]);
        if s.selected && editable {
            let stroke = Stroke::new(1.5, theme::ACCENT);
            if up.is_some() && !s.held {
                painter.add(egui::Shape::line(ring.clone(), stroke));
            } else {
                // Not up (or held elsewhere): a ghost of where it will be.
                painter.add(egui::Shape::convex_polygon(
                    pts.clone(),
                    theme::ACCENT.gamma_multiply(0.08),
                    Stroke::NONE,
                ));
                painter.extend(egui::Shape::dashed_line(&ring, stroke, 6.0, 4.0));
            }
            // The rotate handle's stick, the centre, the handles.
            let top = map.to_view(pl.at(pl.side_local((0, -1))));
            let rot = rotate_view(pl, &map);
            painter.line_segment([top, rot], Stroke::new(1.0, theme::ACCENT));
            painter.circle(rot, 4.0, theme::BG, Stroke::new(1.5, theme::ACCENT));
            let c = map.to_view(pl.centre());
            painter.line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], stroke);
            painter.line_segment([c - vec2(0.0, 5.0), c + vec2(0.0, 5.0)], stroke);
            for side in SIDES {
                let q = map.to_view(pl.at(pl.side_local(side)));
                let size = if side.0 != 0 && side.1 != 0 { 8.0 } else { 6.0 };
                painter.rect(
                    Rect::from_center_size(q, Vec2::splat(size)),
                    1.0,
                    Color32::WHITE,
                    Stroke::new(1.0, theme::ACCENT),
                    egui::StrokeKind::Middle,
                );
            }
        } else if hovered_cue.is_some_and(|(c, _)| c == s.id) {
            painter.add(egui::Shape::line(
                ring,
                Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.7)),
            ));
        }
        // A selected picture's shape mask: its outline, dashed, and its
        // middle and corner handles.
        if s.selected
            && editable
            && let Some(m) = &s.mask
        {
            let mut outline: Vec<Pos2> = mask_outline(pl, m)
                .into_iter()
                .map(|q| map.to_view(q))
                .collect();
            if let Some(first) = outline.first().copied() {
                outline.push(first);
            }
            let stroke = Stroke::new(1.5, theme::STANDBY);
            painter.extend(egui::Shape::dashed_line(&outline, stroke, 5.0, 3.0));
            let [mid, corner] = mask_grips(pl, m).map(|q| map.to_view(q));
            painter.circle(mid, 4.5, Color32::WHITE, Stroke::new(1.0, theme::STANDBY));
            painter.rect(
                Rect::from_center_size(corner, Vec2::splat(7.0)),
                3.5,
                Color32::WHITE,
                Stroke::new(1.0, theme::STANDBY),
                egui::StrokeKind::Middle,
            );
        }
    }
    if mine
        || st
            .preview_edit
            .drag
            .as_ref()
            .is_some_and(|g| g.host == d.host)
    {
        let g = st.preview_edit.guides;
        let stroke = Stroke::new(1.0, theme::STANDBY);
        // A guide on the preview's own edge (the display's, fitted) is drawn
        // just inside it, where it can be seen.
        let near_in = |v: f32, lo: f32, hi: f32| {
            if (v - lo).abs() < 1.5 {
                lo + 1.0
            } else if (v - hi).abs() < 1.5 {
                hi - 1.0
            } else {
                v
            }
        };
        let keep = |p: Pos2| {
            pos2(
                near_in(p.x, d.bars.min.x, d.bars.max.x),
                near_in(p.y, d.bars.min.y, d.bars.max.y),
            )
        };
        if let Some(x) = g.x {
            let a = keep(map.to_view(pos2(x, -map.display.y)));
            let b = keep(map.to_view(pos2(x, 2.0 * map.display.y)));
            painter.line_segment([a, b], stroke);
        }
        if let Some(y) = g.y {
            let a = keep(map.to_view(pos2(-map.display.x, y)));
            let b = keep(map.to_view(pos2(2.0 * map.display.x, y)));
            painter.line_segment([a, b], stroke);
        }
        if let Some(text) = &st.preview_edit.readout {
            chip(
                &painter,
                d.bars.left_bottom() + vec2(6.0, -6.0),
                egui::Align2::LEFT_BOTTOM,
                text,
            );
        }
    }
    #[cfg(test)]
    ui.data_mut(|m| {
        m.insert_temp(
            super::test_key("preview_edit_guides", d.host),
            st.preview_edit.guides,
        );
        // Each box drawn with handles: its cue, its corners on screen, up or a ghost.
        let boxes: Vec<(CueId, [Pos2; 4], bool)> = here
            .iter()
            .filter(|(s, _, _)| s.selected && editable)
            .map(|(s, pl, up)| {
                (
                    s.id,
                    pl.corners().map(|c| map.to_view(c)),
                    up.is_some() && !s.held,
                )
            })
            .collect();
        m.insert_temp(super::test_key("preview_edit_boxes", d.host), boxes);
    });

    // The pointer's shape says what a press takes.
    if let Some((_, g)) = hovered_cue {
        ui.ctx().set_cursor_icon(cursor_for(g, mods.alt));
    }
    if let Some(Drag {
        what: DragWhat::Pictures { grip, crop, .. },
        host,
        ..
    }) = &st.preview_edit.drag
        && *host == d.host
    {
        ui.ctx().set_cursor_icon(match grip {
            Grip::Move => egui::CursorIcon::Grabbing,
            g => cursor_for(*g, *crop),
        });
    }

    // The zoom, and Fit, at the bottom right (while zoomed, or pointed at; not
    // while a picture is dragged: its readout is there).
    if zoomable && !st.preview_edit.dragging() && (!st.preview_edit.view(d.host).is_fit() || over) {
        zoom_chip(ui, st, d);
    }
}

fn rotate_view(pl: &Placed, map: &ViewMap) -> Pos2 {
    let top = map.to_view(pl.at(pl.side_local((0, -1))));
    let c = map.to_view(pl.centre());
    let away = top - c;
    let up = if away.length() > 1e-3 {
        away.normalized()
    } else {
        vec2(0.0, -1.0)
    };
    top + up * ROTATE_STICK
}

/// The handles of a picture on the preview, in the order they are taken.
fn grip_points(pl: &Placed, map: &ViewMap) -> Vec<(Grip, Pos2)> {
    let mut pts = vec![(Grip::Rotate, rotate_view(pl, map))];
    for side in SIDES {
        pts.push((Grip::Side(side), map.to_view(pl.at(pl.side_local(side)))));
    }
    pts
}

fn cursor_for(g: Grip, crop: bool) -> egui::CursorIcon {
    use egui::CursorIcon as C;
    match g {
        Grip::Move => C::Grab,
        Grip::Rotate => C::Alias,
        Grip::Side(_) if crop => C::Crosshair,
        Grip::Side((x, y)) if x == y => C::ResizeNwSe,
        Grip::Side((x, y)) if x == -y => C::ResizeNeSw,
        Grip::Side((0, _)) => C::ResizeVertical,
        Grip::Side(_) => C::ResizeHorizontal,
    }
}

/// A line of small text on a dark chip.
fn chip(painter: &egui::Painter, at: Pos2, align: egui::Align2, text: &str) -> Rect {
    let galley = painter.layout_no_wrap(
        text.to_string(),
        egui::FontId::proportional(theme::size::CAPTION),
        theme::TEXT_STRONG,
    );
    let r = align.anchor_size(at, galley.size()).expand2(vec2(6.0, 3.0));
    painter.rect_filled(r, 4.0, Color32::from_black_alpha(190));
    painter.galley(r.min + vec2(6.0, 3.0), galley, theme::TEXT_STRONG);
    r
}

/// The zoom readout (a double-click fits) and *Fit*.
fn zoom_chip(ui: &mut Ui, st: &mut UiState, d: &OnDisplay) {
    let view = st.preview_edit.view(d.host);
    let painter = ui.painter_at(d.bars);
    let corner = d.bars.right_bottom() - vec2(8.0, 7.0);
    let fit_id = ui.id().with(("preview_fit", d.host));
    let pct_id = ui.id().with(("preview_zoom", d.host));
    // Lit while pointed at (as last frame saw it).
    let lit = |id: egui::Id| ui.ctx().read_response(id).is_some_and(|r| r.hovered());
    let fit_r = chip_lit(
        &painter,
        corner,
        egui::Align2::RIGHT_BOTTOM,
        "Fit",
        lit(fit_id),
    );
    let pct_r = chip_lit(
        &painter,
        pos2(fit_r.min.x - 4.0, corner.y),
        egui::Align2::RIGHT_BOTTOM,
        &format!("{:.0}%", view.zoom * 100.0),
        lit(pct_id),
    );
    let fit = ui
        .interact(fit_r, fit_id, Sense::click())
        .on_hover_text("Fit the display in the preview again (F)");
    let pct = ui.interact(pct_r, pct_id, Sense::click()).on_hover_text(
        "The preview's zoom. The wheel zooms about the pointer; drag the middle button, or \
         on nothing, to pan; double-click here or press F to fit the display again.",
    );
    #[cfg(test)]
    ui.data_mut(|m| {
        m.insert_temp(
            super::test_key("preview_edit_fit", d.host),
            (fit.rect, pct.rect),
        )
    });
    if fit.clicked() || pct.double_clicked() {
        st.preview_edit.views.remove(&d.host);
    }
}

fn chip_lit(painter: &egui::Painter, at: Pos2, align: egui::Align2, text: &str, lit: bool) -> Rect {
    let r = chip(painter, at, align, text);
    if lit {
        painter.rect_stroke(
            r,
            4.0,
            Stroke::new(1.0, theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{IDENTITY, fit_rect, layer_placement};

    fn near(a: Pos2, b: Pos2, what: &str) {
        assert!(
            (a.x - b.x).abs() < 0.05 && (a.y - b.y).abs() < 0.05,
            "{what}: {a:?} != {b:?}"
        );
    }

    /// The corners as the compositor draws them, in display pixels.
    fn compositor_corners(
        source: (u32, u32),
        display: (u32, u32),
        fit: Fit,
        t: &LayerTransform,
    ) -> [Pos2; 4] {
        let p = layer_placement(fit_rect(source, display, fit), display, t);
        let [x0, y0, x1, y1] = p.rect;
        let px = |x: f32, y: f32| {
            let nx = p.xf[0][0] * x + p.xf[0][1] * y + p.xf[0][2];
            let ny = p.xf[1][0] * x + p.xf[1][1] * y + p.xf[1][2];
            pos2(
                (nx + 1.0) / 2.0 * display.0 as f32,
                (1.0 - ny) / 2.0 * display.1 as f32,
            )
        };
        [px(x0, y0), px(x1, y0), px(x1, y1), px(x0, y1)]
    }

    fn transforms() -> Vec<LayerTransform> {
        let t = LayerTransform::default;
        vec![
            t(),
            LayerTransform {
                x: 0.1,
                y: -0.2,
                ..t()
            },
            LayerTransform {
                scale_x: 0.5,
                scale_y: 0.25,
                ..t()
            },
            LayerTransform {
                rotation: 30.0,
                ..t()
            },
            LayerTransform {
                crop: [0.1, 0.2, 0.05, 0.3],
                ..t()
            },
            LayerTransform {
                scale_x: -0.7,
                scale_y: 0.6,
                rotation: -45.0,
                x: 0.2,
                crop: [0.2, 0.0, 0.1, 0.1],
                ..t()
            },
            LayerTransform {
                scale_x: 1.3,
                scale_y: -1.1,
                rotation: 200.0,
                y: 0.3,
                crop: [0.0, 0.4, 0.0, 0.1],
                ..t()
            },
            // A crop past what the compositor allows is cut as it cuts it.
            LayerTransform {
                crop: [0.8, 0.0, 0.7, 2.0],
                ..t()
            },
        ]
    }

    #[test]
    fn the_box_lies_where_the_compositor_draws_the_picture() {
        for source in [(1920, 1080), (1080, 1920), (640, 480)] {
            for display in [(1920, 1080), (1024, 768), (1080, 1920), (3840, 1080)] {
                for fit in Fit::ALL {
                    for t in transforms() {
                        let pl = Placed::new(source, display, fit, t);
                        let want = compositor_corners(source, display, fit, &t);
                        for (k, (a, b)) in pl.corners().iter().zip(want).enumerate() {
                            near(
                                *a,
                                b,
                                &format!("{source:?} on {display:?} {fit:?} {t:?} corner {k}"),
                            );
                        }
                        // And back again.
                        let c = pl.corners()[2];
                        let l = pl.back(c);
                        near(pl.at(l), c, "back and forth");
                    }
                }
            }
        }
    }

    #[test]
    fn a_crop_is_never_negative_or_inverted() {
        let bad = LayerTransform {
            crop: [f32::NAN, -0.5, 1.5, f32::INFINITY],
            ..Default::default()
        };
        let c = sane_crop(&bad);
        assert_eq!(c, [0.0, 0.0, MOST_CROP, 0.0]);
        let pl = Placed::new(
            (100, 100),
            (100, 100),
            Fit::Stretch,
            LayerTransform::default(),
        );
        let s = Start {
            placed: pl,
            grab: pos2(100.0, 50.0),
        };
        // The right edge dragged far past the left one: the inspector's most.
        let t = cropped(&s, (1, 0), pos2(-500.0, 50.0));
        assert!((t.crop[2] - SIDE_CROP).abs() < 1e-5, "{:?}", t.crop);
        // And out past the picture's edge: no crop, never a negative one.
        let t = cropped(&s, (1, 0), pos2(900.0, 50.0));
        assert_eq!(t.crop[2], 0.0);
        // With the left already cut, the right can't pass it.
        let mut cut = pl;
        cut.t.crop[0] = 0.6;
        let s = Start {
            placed: cut,
            grab: pos2(100.0, 50.0),
        };
        let t = cropped(&s, (1, 0), pos2(0.0, 50.0));
        assert!(
            (t.crop[0] + t.crop[2] - MOST_CROP).abs() < 1e-5,
            "{:?}",
            t.crop
        );
        // Cropping leaves the rest of the picture where it was.
        let pl = Placed::new(
            (200, 100),
            (400, 200),
            Fit::Contain,
            LayerTransform {
                rotation: 30.0,
                scale_x: 0.5,
                scale_y: 0.5,
                ..Default::default()
            },
        );
        let grab = pl.at(pl.side_local((-1, -1)));
        let s = Start { placed: pl, grab };
        let t = cropped(&s, (-1, -1), grab + vec2(10.0, 10.0));
        let after = Placed { t, ..pl };
        near(after.corners()[2], pl.corners()[2], "the opposite corner");
        assert!(t.crop[0] > 0.0 && t.crop[1] > 0.0);
    }

    #[test]
    fn a_move_goes_as_far_as_the_pointer() {
        let pl = Placed::new(
            (1920, 1080),
            (1920, 1080),
            Fit::Contain,
            LayerTransform::default(),
        );
        let s = Start {
            placed: pl,
            grab: pos2(500.0, 500.0),
        };
        let t = moved(&s, pos2(596.0, 554.0));
        assert!((t.x - 96.0 / 1920.0).abs() < 1e-6 && (t.y - 54.0 / 1080.0).abs() < 1e-6);
        let after = Placed { t, ..pl };
        near(after.corners()[0], pos2(96.0, 54.0), "top left");
    }

    #[test]
    fn a_corner_scales_keeping_the_shape_and_the_opposite_corner() {
        for t in transforms().into_iter().take(7) {
            let pl = Placed::new((1600, 900), (1920, 1080), Fit::Contain, t);
            let br = pl.at(pl.side_local((1, 1)));
            let s = Start {
                placed: pl,
                grab: br,
            };
            let p = br + vec2(37.0, -11.0);
            let t2 = scaled(&s, (1, 1), p, true);
            let after = Placed { t: t2, ..pl };
            near(
                after.corners()[0],
                pl.corners()[0],
                &format!("{t:?}: the opposite corner stays"),
            );
            let ratio0 = pl.t.scale_x / pl.t.scale_y;
            assert!(
                (t2.scale_x / t2.scale_y - ratio0).abs() < 1e-4,
                "{t:?}: the shape is kept"
            );
            // Shift frees it: the corner goes where the pointer is.
            let t3 = scaled(&s, (1, 1), p, false);
            near(
                Placed { t: t3, ..pl }.at(pl.side_local((1, 1))),
                p,
                &format!("{t:?}: free"),
            );
            near(
                Placed { t: t3, ..pl }.corners()[0],
                pl.corners()[0],
                "free: opposite stays",
            );
        }
        // An edge scales one way only.
        let pl = Placed::new(
            (100, 100),
            (200, 100),
            Fit::Contain,
            LayerTransform::default(),
        );
        let r = pl.at(pl.side_local((1, 0)));
        let t = scaled(
            &Start {
                placed: pl,
                grab: r,
            },
            (1, 0),
            r + vec2(50.0, 30.0),
            true,
        );
        assert!((t.scale_x - 1.5).abs() < 1e-5 && t.scale_y == 1.0, "{t:?}");
        near(
            Placed { t, ..pl }.corners()[0],
            pl.corners()[0],
            "the left edge stays",
        );
        // Dragged past the other side, it stops small, never flips.
        let t = scaled(
            &Start {
                placed: pl,
                grab: r,
            },
            (1, 0),
            r - vec2(400.0, 0.0),
            true,
        );
        assert!((t.scale_x - LEAST_SCALE).abs() < 1e-6, "{t:?}");
        let t = scaled(
            &Start {
                placed: pl,
                grab: r,
            },
            (1, 1),
            pos2(-400.0, -400.0),
            true,
        );
        assert!(
            t.scale_x > 0.0 && t.scale_y > 0.0 && t.scale_x.is_finite(),
            "{t:?}"
        );
        // A scale of 0 or no number is no panic and no NaN.
        let zero = Placed {
            t: LayerTransform {
                scale_x: 0.0,
                scale_y: f32::NAN,
                ..Default::default()
            },
            ..pl
        };
        let t = scaled(
            &Start {
                placed: zero,
                grab: r,
            },
            (1, 1),
            r + vec2(5.0, 5.0),
            true,
        );
        assert!(
            t.scale_x.is_finite() && t.scale_y.is_finite() && t.x.is_finite(),
            "{t:?}"
        );
    }

    #[test]
    fn a_turn_follows_the_pointer_about_the_middle() {
        let pl = Placed::new(
            (100, 100),
            (1000, 1000),
            Fit::Stretch,
            LayerTransform {
                scale_x: 0.2,
                scale_y: 0.2,
                ..Default::default()
            },
        );
        let c = pl.centre();
        let s = Start {
            placed: pl,
            grab: c + vec2(100.0, 0.0),
        };
        let t = rotated(&s, c + vec2(0.0, 100.0), None, false);
        assert!((t.rotation - 90.0).abs() < 1e-3, "{t:?}");
        // Near a quarter turn it snaps there, unless snapping is off.
        let t = rotated(&s, c + vec2(100.0, 5.0), None, true);
        assert_eq!(t.rotation, 0.0);
        let t = rotated(&s, c + vec2(100.0, 5.0), None, false);
        assert!(t.rotation > 2.0);
        // Shift: whole 15° steps.
        let t = rotated(&s, c + vec2(100.0, 40.0), Some(15.0), true);
        assert_eq!(t.rotation % 15.0, 0.0);
        // A cropped picture turns about its own middle.
        let cut = Placed {
            t: LayerTransform {
                crop: [0.5, 0.0, 0.0, 0.0],
                ..pl.t
            },
            ..pl
        };
        let c = cut.centre();
        let s = Start {
            placed: cut,
            grab: c + vec2(100.0, 0.0),
        };
        let t = rotated(&s, c + vec2(0.0, 100.0), None, false);
        near(Placed { t, ..cut }.centre(), c, "the middle stays");
    }

    #[test]
    fn snapping_takes_the_nearest_line_in_reach() {
        assert_eq!(snap(&[10.0, 50.0], &[0.0, 100.0], 8.0), None);
        assert_eq!(snap(&[3.0, 50.0], &[0.0, 100.0], 8.0), Some((-3.0, 0.0)));
        assert_eq!(
            snap(&[95.0, 101.0], &[0.0, 100.0], 8.0),
            Some((-1.0, 100.0))
        );
        assert_eq!(
            snap(&[3.0], &[0.0], -1.0),
            None,
            "a reach under 0 never snaps"
        );
        let display = vec2(1920.0, 1080.0);
        let other = Rect::from_min_max(pos2(1000.0, 100.0), pos2(1400.0, 400.0));
        let targets = Targets::new(display, &[other]);
        let pl = Placed::new(
            (1920, 1080),
            (1920, 1080),
            Fit::Contain,
            LayerTransform {
                scale_x: 0.25,
                scale_y: 0.25,
                ..Default::default()
            },
        );
        // A quarter-size picture moved so its left edge is 5 px from the other's right.
        let s = Start {
            placed: pl,
            grab: pl.centre(),
        };
        let b = pl.bounds();
        let to = pl.centre() + vec2(1405.0 - b.min.x, 0.0);
        let (t, g) = snapped_move(&s, to, &targets, 8.0);
        assert_eq!(g.x, Some(1400.0));
        near(
            Placed { t, ..pl }.bounds().min,
            pos2(1400.0, b.min.y),
            "snapped to the other's edge",
        );
        // The centre lines too (its middle is already on them).
        assert_eq!(g.y, Some(540.0));
        // Without snapping it goes where it was put.
        let (t, g) = snapped_move(&s, to, &targets, -1.0);
        assert_eq!(g, Guides::default());
        near(
            Placed { t, ..pl }.bounds().min,
            pos2(1405.0, b.min.y),
            "free",
        );
        // An edge scaled near the display's right edge meets it.
        let r = pl.at(pl.side_local((1, 0)));
        let s = Start {
            placed: pl,
            grab: r,
        };
        let (t, g) = snapped_scale(&s, (1, 0), pos2(1915.0, r.y), true, &targets, 8.0);
        assert_eq!(g.x, Some(1920.0));
        near(
            Placed { t, ..pl }.at(pl.side_local((1, 0))),
            pos2(1920.0, r.y),
            "edge at the display's edge",
        );
        // A corner keeping its shape meets the nearer line, the other follows.
        let br = pl.at(pl.side_local((1, 1)));
        let s = Start {
            placed: pl,
            grab: br,
        };
        let (t, g) = snapped_scale(&s, (1, 1), pos2(1397.0, 786.0), true, &targets, 8.0);
        assert_eq!(g.x, Some(1400.0));
        assert!((t.scale_x - t.scale_y).abs() < 1e-5);
        let c = Placed { t, ..pl }.at(pl.side_local((1, 1)));
        assert!((c.x - 1400.0).abs() < 0.05, "the corner on the line: {c:?}");
        // A crop's side meets the display's middle.
        let l = pl.at(pl.side_local((-1, 0)));
        let s = Start {
            placed: pl,
            grab: l,
        };
        let (t, g) = snapped_crop(&s, (-1, 0), pos2(963.0, l.y), &targets, 8.0);
        assert_eq!(g.x, Some(960.0));
        near(
            Placed { t, ..pl }.at(Placed { t, ..pl }.side_local((-1, 0))),
            pos2(960.0, l.y),
            "crop at the middle",
        );
    }

    #[test]
    fn the_readout_says_where_in_display_pixels() {
        let pl = Placed::new(
            (1920, 1080),
            (1920, 1080),
            Fit::Contain,
            LayerTransform {
                x: 0.25,
                scale_x: 0.5,
                scale_y: 0.5,
                ..Default::default()
            },
        );
        assert_eq!(readout(&pl), "X 960  Y 270  W 960  H 540");
        let cut = Placed {
            t: LayerTransform {
                rotation: 12.5,
                crop: [0.1, 0.0, 0.0, 0.5],
                ..pl.t
            },
            ..pl
        };
        assert_eq!(
            readout(&cut),
            "X 1056  Y 270  W 864  H 270  12.5°  Crop L 96 T 0 R 0 B 270"
        );
    }

    #[test]
    fn preview_and_display_points_map_both_ways_with_zoom_and_a_corner_pin() {
        let fit = Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 450.0));
        for view in [
            View::default(),
            View {
                zoom: 2.5,
                pan: vec2(-120.0, 40.0),
            },
        ] {
            for warp in [
                IDENTITY,
                crate::gpu::corner_pin(&[[0.1, 0.05], [0.95, 0.0], [0.9, 1.0], [0.0, 0.9]]),
            ] {
                let map = ViewMap::new(view.rect(fit, MOST_ZOOM), (1920, 1080), warp).unwrap();
                for p in [pos2(0.0, 0.0), pos2(1920.0, 1080.0), pos2(400.0, 900.0)] {
                    let q = map.to_view(p);
                    let back = map.to_display(q);
                    assert!((back - p).length() < 0.05, "{p:?} -> {q:?} -> {back:?}");
                }
            }
        }
        let map = ViewMap::new(fit, (1920, 1080), IDENTITY).unwrap();
        near(
            map.to_view(pos2(1920.0, 1080.0)),
            fit.max,
            "the display's far corner",
        );
        assert!((map.px_per_point() - 2.4).abs() < 1e-4);
        // A pin folded flat can't be undone: no handles, no panic.
        let flat = [[0.0; 4]; 3];
        assert!(ViewMap::new(fit, (1920, 1080), flat).is_none());
    }

    #[test]
    fn the_wheel_zooms_about_the_pointer_within_limits() {
        let fit = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 450.0));
        let v = View::default();
        let at = pos2(600.0, 100.0);
        let map0 = ViewMap::new(v.rect(fit, MOST_ZOOM), (1920, 1080), IDENTITY).unwrap();
        let under = map0.to_display(at);
        let z = v.zoom_at(fit, at, 2.0, MOST_ZOOM);
        assert_eq!(z.zoom, 2.0);
        let map1 = ViewMap::new(z.rect(fit, MOST_ZOOM), (1920, 1080), IDENTITY).unwrap();
        near(
            map1.to_display(at),
            under,
            "the same spot stays under the pointer",
        );
        assert_eq!(v.zoom_at(fit, at, 1000.0, MOST_ZOOM).zoom, MOST_ZOOM);
        assert_eq!(v.zoom_at(fit, at, 0.0001, MOST_ZOOM).zoom, LEAST_ZOOM);
        assert_eq!(v.zoom_at(fit, at, f32::NAN, MOST_ZOOM).zoom, 1.0);
        // A big preview zooms less far: the picture stays a size the GPU draws.
        assert!(most_zoom(Rect::from_min_size(Pos2::ZERO, vec2(2000.0, 1000.0)), 2.0) < 2.0);
        assert_eq!(
            most_zoom(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 225.0)), 1.0),
            MOST_ZOOM
        );
        // A pan keeps the picture over the middle.
        let p = View {
            zoom: 2.0,
            pan: Vec2::ZERO,
        }
        .panned(vec2(5000.0, -5000.0), fit);
        assert_eq!(p.pan, vec2(800.0, -450.0));
        assert!(View::default().is_fit() && !p.is_fit());
    }

    #[test]
    fn a_pinned_display_point_lands_where_the_pin_puts_it() {
        let fit = Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 450.0));
        let pin = crate::gpu::corner_pin(&[[0.1, 0.05], [0.95, 0.0], [0.9, 1.0], [0.0, 0.9]]);
        let map = ViewMap::new(fit, (1920, 1080), pin).unwrap();
        near(
            map.to_view(pos2(0.0, 0.0)),
            pos2(100.0 + 80.0, 50.0 + 22.5),
            "top left",
        );
        near(
            map.to_view(pos2(1920.0, 1080.0)),
            pos2(100.0 + 720.0, 50.0 + 450.0),
            "bottom right",
        );
        near(
            map.to_view(pos2(0.0, 1080.0)),
            pos2(100.0, 50.0 + 405.0),
            "bottom left",
        );
    }

    #[test]
    fn a_crop_cut_short_of_a_line_shows_no_guide() {
        let pl = Placed::new(
            (1920, 1080),
            (1920, 1080),
            Fit::Contain,
            LayerTransform {
                scale_x: 0.25,
                scale_y: 0.25,
                ..Default::default()
            },
        );
        let other = Rect::from_min_max(pos2(1178.0, 0.0), pos2(1300.0, 100.0));
        let targets = Targets::new(vec2(1920.0, 1080.0), &[other]);
        let l = pl.at(pl.side_local((-1, 0)));
        let s = Start {
            placed: pl,
            grab: l,
        };
        let (t, g) = snapped_crop(&s, (-1, 0), pos2(1172.0, l.y), &targets, 8.0);
        assert!(t.crop[0] <= SIDE_CROP + 1e-6, "{t:?}");
        assert_eq!(g.x, None, "the side stopped short of the line");
    }

    #[test]
    fn a_huge_turn_from_a_file_is_brought_round_without_hanging() {
        let pl = Placed::new(
            (100, 100),
            (1000, 1000),
            Fit::Stretch,
            LayerTransform {
                rotation: 1e12,
                ..Default::default()
            },
        );
        let c = pl.centre();
        let s = Start {
            placed: pl,
            grab: c + vec2(100.0, 0.0),
        };
        let t = rotated(&s, c + vec2(0.0, 100.0), None, false);
        assert!(t.rotation.is_finite() && t.rotation.abs() <= 360.0, "{t:?}");
    }

    #[test]
    fn a_handle_is_taken_before_the_picture_under_it() {
        let pts = [
            (Grip::Rotate, pos2(50.0, -20.0)),
            (Grip::Side((-1, -1)), pos2(0.0, 0.0)),
            (Grip::Side((0, -1)), pos2(50.0, 0.0)),
        ];
        assert_eq!(
            grip_at(&pts, true, pos2(3.0, 2.0), 7.0),
            Some(Grip::Side((-1, -1)))
        );
        assert_eq!(
            grip_at(&pts, true, pos2(50.0, -18.0), 7.0),
            Some(Grip::Rotate)
        );
        assert_eq!(grip_at(&pts, true, pos2(30.0, 30.0), 7.0), Some(Grip::Move));
        assert_eq!(grip_at(&pts, false, pos2(30.0, 30.0), 7.0), None);
    }
    /// A shape mask's handles lie where the compositor draws its middle and
    /// its box's corner, however the picture is moved, scaled, turned and
    /// cropped; dragging its middle moves it as far as the pointer, its
    /// corner sizes it to the pointer.
    #[test]
    fn a_masks_handles_follow_its_picture_and_drag_as_far_as_the_pointer() {
        use crate::show::{MaskKind, MaskShape};
        let shape = MaskShape {
            kind: MaskKind::Rectangle,
            x: 0.1,
            y: -0.2,
            width: 0.4,
            height: 0.3,
            ..Default::default()
        };
        for t in transforms() {
            let pl = Placed::new((640, 360), (1920, 1080), Fit::Contain, t);
            if !sane_transform(&t) || pl.scale().x.abs() < 0.3 || pl.scale().y.abs() < 0.3 {
                continue;
            }
            // The middle: the picture's uv (0.6, 0.3) where the compositor puts it.
            let [mid, corner] = mask_grips(&pl, &shape);
            let uv_at =
                |u: f32, v: f32| pl.at(pos2((u - 0.5) * pl.fitted.x, (v - 0.5) * pl.fitted.y));
            near(mid, uv_at(0.6, 0.3), "middle");
            near(corner, uv_at(0.8, 0.45), "corner");
            // Moved by the pointer's travel.
            let to = mid + vec2(37.0, -12.0);
            let moved = mask_dragged(&shape, &pl, false, mid, to);
            near(mask_grips(&pl, &moved)[0], to, "moved middle");
            assert!((moved.width - shape.width).abs() < 1e-6);
            // Sized to the pointer, about its middle.
            let to = corner + vec2(20.0, 15.0);
            let sized = mask_dragged(&shape, &pl, true, corner, to);
            near(mask_grips(&pl, &sized)[0], mid, "kept middle");
            near(mask_grips(&pl, &sized)[1], to, "sized corner");
            // An ellipse's outline goes through its box's sides' middles.
            let ellipse = MaskShape {
                kind: MaskKind::Ellipse,
                ..shape.clone()
            };
            let ring = mask_outline(&pl, &ellipse);
            near(ring[0], uv_at(0.8, 0.3), "ellipse's right");
            near(ring[12], uv_at(0.6, 0.45), "ellipse's bottom");
        }
    }
}
