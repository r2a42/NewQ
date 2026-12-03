//! Panning a sound placed in the room over the speakers by where they are
//! (object audio, `show::room`). Pure: worked out off the audio thread (the
//! engine's tick, `engine/place.rs`) whenever a position or the layout
//! changes; the mixer only ramps from the gains it had to the new ones.
//!
//! Two ways, both giving gains whose squares add up to 1 (the sound's power
//! is the same wherever it is):
//!
//! - **DBAP**, distance-based amplitude panning (Lossius, Baltazar and de la
//!   Hogue, ICMC 2009), the default: each speaker's gain falls with its
//!   distance from the source, by `rolloff` dB each time the distance
//!   doubles: g_i = k / d_i^a, a = rolloff / (20 log10 2), with
//!   d_i = sqrt(|source - speaker_i|^2 + spread^2 + FLOOR^2). It needs no
//!   listening position and no particular layout, so it suits a theatre's
//!   speakers hung wherever the rig allows, one speaker, two, a row or a
//!   cluster. The spread (metres) blurs the source over more speakers.
//!   Outside the speakers it tends to all of them evenly (the paper's convex
//!   hull correction is not made).
//! - **VBAP**, vector-base amplitude panning (Pulkki, 1997), from the middle
//!   of the speakers (their centroid, the listening place): the source's
//!   direction from there is made of the two (a flat layout: a ring, a wall)
//!   or three (a dome: the faces of the directions' convex hull) speakers
//!   around it. Exact at a speaker. Speakers all in a line are panned
//!   between neighbours by where the source is along the line (equal power).
//!   A direction no pair or face holds goes to the pair or face closest to
//!   holding it (gains below 0 are 0); a source at the middle, or straight
//!   off a flat layout's plane, has no direction there and plays on all the
//!   speakers alike (DBAP is used only if VBAP has no speaker at all). The spread
//!   mixes in all the speakers evenly, by spread / (spread + the layout's
//!   mean radius).
//!
//! A speaker whose place isn't a number (a hand-edited file) is left out
//! (gain 0); a source that isn't is at the middle; a spread or rolloff that
//! isn't is the default. Nothing here panics or gives a non-number.

/// A point in the room (metres; the 3D stage's: right-handed, Y up).
pub type P3 = [f32; 3];

/// The least distance DBAP reckons with (metres), so a source right at a
/// speaker gives it all but `(FLOOR / d)^2` of the power (d: the next speaker).
pub const FLOOR: f64 = 0.001;

/// DBAP's rolloff when none (or nonsense) is given: 6 dB a doubling, the
/// inverse-distance law.
pub const DEFAULT_ROLLOFF: f32 = 6.0;

/// How a source is spread over the speakers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    /// Rolloff in dB per doubling of distance.
    Dbap {
        rolloff_db: f32,
    },
    Vbap,
}

type V = [f64; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn len(a: V) -> f64 {
    dot(a, a).sqrt()
}
fn scale(a: V, k: f64) -> V {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn unit(a: V) -> Option<V> {
    let l = len(a);
    (l.is_finite() && l > 1e-9).then(|| scale(a, 1.0 / l))
}

fn finite(p: P3) -> Option<V> {
    p.iter()
        .all(|v| v.is_finite())
        .then(|| [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])])
}

/// The inverse of the 3x3 matrix whose rows are `r` (None if it is singular).
fn inverse3(r: [V; 3]) -> Option<[V; 3]> {
    let det = dot(r[0], cross(r[1], r[2]));
    if !det.is_finite() || det.abs() < 1e-9 {
        return None;
    }
    // Columns of the inverse are the cross products over the determinant;
    // kept as rows of its transpose, so g = source · col_k.
    let c0 = scale(cross(r[1], r[2]), 1.0 / det);
    let c1 = scale(cross(r[2], r[0]), 1.0 / det);
    let c2 = scale(cross(r[0], r[1]), 1.0 / det);
    Some([c0, c1, c2])
}

/// Make `g` (some of it maybe negative or not numbers) gains of power 1: the
/// negative are 0; false when nothing is left.
fn normalise(g: &mut [f64]) -> bool {
    for v in g.iter_mut() {
        if !v.is_finite() || *v < 0.0 {
            *v = 0.0;
        }
    }
    let p = g.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !p.is_finite() || p <= 1e-12 {
        return false;
    }
    for v in g.iter_mut() {
        *v /= p;
    }
    true
}

/// How a VBAP layout is cut up, worked out once for the speakers.
#[derive(Clone, Debug)]
enum Shape {
    /// No speakers, or one: it gets everything.
    None,
    /// All in a line: (speaker, where along the line), in order, and the line.
    Line(Vec<(usize, f64)>, V),
    /// All in a plane: pairs of neighbours around the middle, by angle, with
    /// the inverse of their 2x2 base; the plane's two axes.
    Flat(Vec<(usize, usize, [[f64; 2]; 2])>, V, V),
    /// The faces of the hull of their directions, with the inverse bases.
    Solid(Vec<([usize; 3], [V; 3])>),
}

/// Speakers set out for panning: worked out once, then asked for gains.
#[derive(Clone, Debug)]
pub struct Panner {
    method: Method,
    /// Each speaker's place, or None (it isn't a number: it gets nothing).
    at: Vec<Option<V>>,
    /// Their middle, and how far they are from it on average.
    centre: V,
    radius: f64,
    shape: Shape,
}

impl Panner {
    /// `speakers` in the order the gains are wanted.
    pub fn new(speakers: &[P3], method: Method) -> Panner {
        let at: Vec<Option<V>> = speakers.iter().map(|p| finite(*p)).collect();
        let valid: Vec<(usize, V)> = at
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.map(|p| (i, p)))
            .collect();
        let n = valid.len().max(1) as f64;
        let mut centre = [0.0; 3];
        for (_, p) in &valid {
            for k in 0..3 {
                centre[k] += p[k] / n;
            }
        }
        let radius = valid.iter().map(|(_, p)| len(sub(*p, centre))).sum::<f64>() / n;
        let shape = match method {
            Method::Vbap => vbap_shape(&valid, centre, radius),
            Method::Dbap { .. } => Shape::None,
        };
        Panner {
            method,
            at,
            centre,
            radius,
            shape,
        }
    }

    /// How many speakers it has (as given, those left out too).
    pub fn speakers(&self) -> usize {
        self.at.len()
    }

    /// Each speaker's gain for a source at `source`, `spread` metres wide,
    /// into `out` (as long as the speakers; more is left alone). Their
    /// squares add up to 1, unless no speaker has a place (then all are 0).
    pub fn gains(&self, source: P3, spread: f32, out: &mut [f32]) {
        let n = self.at.len().min(out.len());
        let mut g = [0.0f64; 64];
        let mut big;
        let g: &mut [f64] = if n <= g.len() {
            &mut g[..n]
        } else {
            big = vec![0.0; n];
            &mut big
        };
        let src = finite(source).unwrap_or(self.centre);
        let spread = if spread.is_finite() && spread > 0.0 {
            f64::from(spread)
        } else {
            0.0
        };
        let ok = match self.method {
            Method::Dbap { rolloff_db } => self.dbap(src, spread, rolloff_db, g),
            Method::Vbap => self.vbap(src, spread, g) || self.dbap(src, spread, DEFAULT_ROLLOFF, g),
        };
        if !ok {
            // No speaker has a place: silence (nowhere to put it).
            g.fill(0.0);
        }
        // (A share under 1e-7 is nothing: -140 dB.)
        for (o, v) in out.iter_mut().zip(g.iter()) {
            *o = if *v < 1e-7 { 0.0 } else { *v as f32 };
        }
    }

    fn dbap(&self, src: V, spread: f64, rolloff_db: f32, g: &mut [f64]) -> bool {
        let rolloff = if rolloff_db.is_finite() && rolloff_db > 0.0 {
            f64::from(rolloff_db).min(60.0)
        } else {
            f64::from(DEFAULT_ROLLOFF)
        };
        let a = rolloff / (20.0 * 2f64.log10());
        let blur = spread * spread + FLOOR * FLOOR;
        // In logs, so a close source and a steep rolloff don't overflow.
        let mut most = f64::NEG_INFINITY;
        for (i, p) in self.at.iter().enumerate().take(g.len()) {
            g[i] = match p {
                Some(p) => {
                    let d2 = dot(sub(src, *p), sub(src, *p)) + blur;
                    let l = -0.5 * a * d2.ln();
                    most = most.max(l);
                    l
                }
                None => f64::NEG_INFINITY,
            };
        }
        if !most.is_finite() {
            return false;
        }
        for v in g.iter_mut() {
            *v = if v.is_finite() {
                (*v - most).exp()
            } else {
                0.0
            };
        }
        normalise(g)
    }

    fn vbap(&self, src: V, spread: f64, g: &mut [f64]) -> bool {
        g.fill(0.0);
        let valid: Vec<usize> = (0..g.len()).filter(|i| self.at[*i].is_some()).collect();
        let Some(&first) = valid.first() else {
            return false;
        };
        let dir = unit(sub(src, self.centre));
        let placed = match (&self.shape, dir) {
            (Shape::None, _) => {
                g[first] = 1.0;
                true
            }
            (Shape::Line(order, axis), _) => {
                let t = dot(sub(src, self.centre), *axis);
                line_gains(order, t, g);
                true
            }
            // At the middle: no direction, all of them alike.
            (_, None) => false,
            (Shape::Flat(pairs, u, v), Some(d)) => {
                let d2 = [dot(d, *u), dot(d, *v)];
                let d2 = match unit([d2[0], d2[1], 0.0]) {
                    Some(x) => [x[0], x[1]],
                    // Straight above or below the plane: no direction in it.
                    None => [0.0, 0.0],
                };
                d2 != [0.0, 0.0] && flat_gains(pairs, d2, g)
            }
            (Shape::Solid(faces), Some(d)) => solid_gains(faces, d, g),
        };
        if !placed {
            for i in &valid {
                g[*i] = 1.0;
            }
        }
        if spread > 0.0 {
            let w = if self.radius > 1e-9 {
                spread / (spread + self.radius)
            } else {
                1.0
            };
            let even = 1.0 / (valid.len() as f64).sqrt();
            normalise(g);
            for i in &valid {
                g[*i] = (1.0 - w) * g[*i] + w * even;
            }
        }
        normalise(g)
    }
}

/// How a VBAP layout is cut up: by whether the speakers are in a line, in a
/// plane, or around the middle.
fn vbap_shape(valid: &[(usize, V)], centre: V, radius: f64) -> Shape {
    let tol = (radius * 0.02).max(1e-6);
    if valid.len() < 2 || radius <= 1e-9 {
        return Shape::None;
    }
    // The line through the two farthest apart.
    let mut far = (0, 0, 0.0);
    for (a, (_, p)) in valid.iter().enumerate() {
        for (b, (_, q)) in valid.iter().enumerate().skip(a + 1) {
            let d = len(sub(*p, *q));
            if d > far.2 {
                far = (a, b, d);
            }
        }
    }
    let Some(axis) = unit(sub(valid[far.1].1, valid[far.0].1)) else {
        return Shape::None;
    };
    // The point farthest from that line gives the plane.
    let mut off = (None, 0.0);
    for (_, p) in valid {
        let r = sub(*p, valid[far.0].1);
        let away = len(sub(r, scale(axis, dot(r, axis))));
        if away > off.1 {
            off = (Some(*p), away);
        }
    }
    let (Some(o), true) = (off.0, off.1 > tol) else {
        let mut order: Vec<(usize, f64)> = valid
            .iter()
            .map(|(i, p)| (*i, dot(sub(*p, centre), axis)))
            .collect();
        order.sort_by(|a, b| a.1.total_cmp(&b.1));
        return Shape::Line(order, axis);
    };
    let normal = unit(cross(axis, sub(o, valid[far.0].1)));
    let flat = normal.is_some_and(|n| {
        valid
            .iter()
            .all(|(_, p)| dot(sub(*p, valid[far.0].1), n).abs() <= tol)
    });
    if let (true, Some(n)) = (flat, normal) {
        let u = axis;
        let v = cross(n, u);
        let mut round: Vec<(usize, f64)> = valid
            .iter()
            .map(|(i, p)| {
                let r = sub(*p, centre);
                (*i, dot(r, v).atan2(dot(r, u)))
            })
            .collect();
        round.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut pairs = Vec::new();
        for k in 0..round.len() {
            let (a, b) = (round[k].0, round[(k + 1) % round.len()].0);
            if a == b {
                continue;
            }
            let pa = valid.iter().find(|x| x.0 == a).map(|x| x.1);
            let pb = valid.iter().find(|x| x.0 == b).map(|x| x.1);
            let (Some(pa), Some(pb)) = (pa, pb) else {
                continue;
            };
            let da = unit(sub(pa, centre)).map(|d| [dot(d, u), dot(d, v)]);
            let db = unit(sub(pb, centre)).map(|d| [dot(d, u), dot(d, v)]);
            if let (Some(da), Some(db)) = (da, db) {
                let det = da[0] * db[1] - da[1] * db[0];
                if det.abs() > 1e-9 {
                    // g = [x y] · inv, inv's columns per speaker.
                    let inv = [[db[1] / det, -da[1] / det], [-db[0] / det, da[0] / det]];
                    pairs.push((a, b, inv));
                }
            }
        }
        return Shape::Flat(pairs, u, v);
    }
    // Around the middle: the faces of the hull of the directions.
    let dirs: Vec<(usize, V)> = valid
        .iter()
        .filter_map(|(i, p)| unit(sub(*p, centre)).map(|d| (*i, d)))
        .collect();
    let mut faces = Vec::new();
    // The triangles kept, with their planes: where four or more speakers
    // share a face of the hull (a box's side), one triangulation of it is
    // kept, never two that overlap (the sound would jump between them).
    let mut kept: Vec<([V; 3], V)> = Vec::new();
    let m = dirs.len();
    for a in 0..m {
        for b in a + 1..m {
            for c in b + 1..m {
                let (pa, pb, pc) = (dirs[a].1, dirs[b].1, dirs[c].1);
                let Some(n) = unit(cross(sub(pb, pa), sub(pc, pa))) else {
                    continue;
                };
                let side = |p: V| dot(n, sub(p, pa));
                let above = dirs.iter().any(|(_, p)| side(*p) > 1e-7);
                let below = dirs.iter().any(|(_, p)| side(*p) < -1e-7);
                if above && below {
                    continue;
                }
                let tri = [pa, pb, pc];
                if kept.iter().any(|(k, kn)| overlap(&tri, n, k, *kn)) {
                    continue;
                }
                if let Some(inv) = inverse3(tri) {
                    faces.push(([dirs[a].0, dirs[b].0, dirs[c].0], inv));
                    kept.push((tri, n));
                }
            }
        }
    }
    Shape::Solid(faces)
}

/// Whether two triangles of the hull (`n`, `kn` their normals) lie in one
/// plane and overlap there (more than an edge or a corner in common).
fn overlap(t: &[V; 3], n: V, k: &[V; 3], kn: V) -> bool {
    let same_plane = dot(n, kn).abs() > 1.0 - 1e-9 && dot(n, sub(k[0], t[0])).abs() < 1e-7;
    if !same_plane {
        return false;
    }
    let Some(u) = unit(sub(t[1], t[0])) else {
        return false;
    };
    let w = cross(n, u);
    let flat = |p: V| [dot(sub(p, t[0]), u), dot(sub(p, t[0]), w)];
    let a = t.map(flat);
    let b = k.map(flat);
    // An edge of one crossing an edge of the other.
    let cross2 = |o: [f64; 2], p: [f64; 2], q: [f64; 2]| {
        (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0])
    };
    let eps = 1e-9;
    for i in 0..3 {
        let (p1, p2) = (a[i], a[(i + 1) % 3]);
        for j in 0..3 {
            let (q1, q2) = (b[j], b[(j + 1) % 3]);
            let d1 = cross2(q1, q2, p1);
            let d2 = cross2(q1, q2, p2);
            let d3 = cross2(p1, p2, q1);
            let d4 = cross2(p1, p2, q2);
            if ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
                && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))
            {
                return true;
            }
        }
    }
    // Or one's middle inside the other.
    let inside = |p: [f64; 2], tri: &[[f64; 2]; 3]| {
        let s = [
            cross2(tri[0], tri[1], p),
            cross2(tri[1], tri[2], p),
            cross2(tri[2], tri[0], p),
        ];
        s.iter().all(|v| *v > eps) || s.iter().all(|v| *v < -eps)
    };
    let mid = |tri: &[[f64; 2]; 3]| {
        [
            (tri[0][0] + tri[1][0] + tri[2][0]) / 3.0,
            (tri[0][1] + tri[1][1] + tri[2][1]) / 3.0,
        ]
    };
    inside(mid(&a), &b) || inside(mid(&b), &a)
}

/// Between the two neighbours along the line (equal power), or the end one.
fn line_gains(order: &[(usize, f64)], t: f64, g: &mut [f64]) {
    let Some(first) = order.first() else { return };
    let last = order[order.len() - 1];
    if t <= first.1 {
        g[first.0] = 1.0;
        return;
    }
    if t >= last.1 {
        g[last.0] = 1.0;
        return;
    }
    for w in order.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t >= a.1 && t <= b.1 {
            let span = b.1 - a.1;
            let x = if span > 1e-12 { (t - a.1) / span } else { 0.0 };
            let th = x * std::f64::consts::FRAC_PI_2;
            g[a.0] = th.cos();
            g[b.0] = th.sin();
            return;
        }
    }
}

/// The pair whose gains are both at least 0, or else the one closest to it.
fn flat_gains(pairs: &[(usize, usize, [[f64; 2]; 2])], d: [f64; 2], g: &mut [f64]) -> bool {
    let mut best: Option<(f64, usize, usize, f64, f64)> = None;
    for &(a, b, inv) in pairs {
        let ga = d[0] * inv[0][0] + d[1] * inv[1][0];
        let gb = d[0] * inv[0][1] + d[1] * inv[1][1];
        let worst = ga.min(gb);
        if best.is_none_or(|x| worst > x.0) {
            best = Some((worst, a, b, ga, gb));
        }
    }
    let Some((_, a, b, ga, gb)) = best else {
        return false;
    };
    g[a] = ga.max(0.0);
    g[b] += gb.max(0.0);
    g.iter().any(|v| *v > 1e-12)
}

/// The face whose gains are all at least 0, or else the one closest to it.
fn solid_gains(faces: &[([usize; 3], [V; 3])], d: V, g: &mut [f64]) -> bool {
    let mut best: Option<(f64, [usize; 3], [f64; 3])> = None;
    for &(ix, inv) in faces {
        let gs = [dot(d, inv[0]), dot(d, inv[1]), dot(d, inv[2])];
        let worst = gs[0].min(gs[1]).min(gs[2]);
        if best.is_none_or(|x| worst > x.0) {
            best = Some((worst, ix, gs));
        }
    }
    let Some((_, ix, gs)) = best else {
        return false;
    };
    for k in 0..3 {
        g[ix[k]] += gs[k].max(0.0);
    }
    g.iter().any(|v| *v > 1e-12)
}

#[cfg(test)]
#[path = "pan_tests.rs"]
mod tests;
