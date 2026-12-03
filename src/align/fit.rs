//! A smooth map fitted to many noisy correspondences, robustly: a
//! homography (a flat screen seen at an angle), plus what is left over (a
//! curved or uneven screen, a lens) on a grid of nodes, each the middle of a
//! local, weighted, outlier-trimmed linear fit of the samples around it.
//! Nodes with too few samples (an occluded patch, past the lit area) and
//! nodes that disagree with their neighbours (outliers) are filled from
//! their neighbours by a harmonic fill, which stays between the values
//! around it, so a hole or a wild reading can't fold what is made from it.
//! Between nodes the left-over is a Catmull-Rom spline, smooth to the eye.

use crate::calib::linalg;

/// A correspondence with a weight: (from, to, weight).
pub type Weighted = ([f64; 2], [f64; 2], f64);

/// A plane-to-plane homography, row by row (`[x, y, 1]` in).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Homography(pub [f64; 9]);

impl Homography {
    pub const IDENTITY: Homography = Homography([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

    /// Where `p` goes, and the denominator (its sign says which side of the
    /// horizon `p` is on).
    pub fn apply_w(&self, p: [f64; 2]) -> ([f64; 2], f64) {
        let h = &self.0;
        let w = h[6] * p[0] + h[7] * p[1] + h[8];
        let x = (h[0] * p[0] + h[1] * p[1] + h[2]) / w;
        let y = (h[3] * p[0] + h[4] * p[1] + h[5]) / w;
        ([x, y], w)
    }

    pub fn apply(&self, p: [f64; 2]) -> [f64; 2] {
        self.apply_w(p).0
    }

    pub fn then(&self, after: &Homography) -> Homography {
        let (a, b) = (&after.0, &self.0);
        let mut out = [0.0; 9];
        for r in 0..3 {
            for c in 0..3 {
                out[r * 3 + c] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + c]).sum();
            }
        }
        Homography(out)
    }

    pub fn inverse(&self) -> Option<Homography> {
        let h = &self.0;
        let m = [[h[0], h[1], h[2]], [h[3], h[4], h[5]], [h[6], h[7], h[8]]];
        let i = linalg::inverse(&m)?;
        Some(Homography([
            i[0][0], i[0][1], i[0][2], i[1][0], i[1][1], i[1][2], i[2][0], i[2][1], i[2][2],
        ]))
    }

    /// The homography taking the unit square's corners (top left, top
    /// right, bottom right, bottom left) to `quad`'s.
    pub fn from_unit_square(quad: &[[f64; 2]; 4]) -> Option<Homography> {
        let src = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let pairs: Vec<Weighted> = (0..4).map(|i| (src[i], quad[i], 1.0)).collect();
        dlt(&pairs)
    }
}

/// A homography by normalised, weighted DLT: (from, to, weight).
pub fn dlt(pairs: &[Weighted]) -> Option<Homography> {
    if pairs.len() < 4 {
        return None;
    }
    // Normalise each side: centred, mean distance √2.
    let norm = |pick: &dyn Fn(&Weighted) -> [f64; 2]| {
        let n = pairs.len() as f64;
        let c = pairs.iter().fold([0.0, 0.0], |a, p| {
            let q = pick(p);
            [a[0] + q[0] / n, a[1] + q[1] / n]
        });
        let d = pairs
            .iter()
            .map(|p| {
                let q = pick(p);
                ((q[0] - c[0]).powi(2) + (q[1] - c[1]).powi(2)).sqrt()
            })
            .sum::<f64>()
            / n;
        let s = if d > 1e-12 { 2f64.sqrt() / d } else { 1.0 };
        Homography([s, 0.0, -s * c[0], 0.0, s, -s * c[1], 0.0, 0.0, 1.0])
    };
    let ns = norm(&|p| p.0);
    let nd = norm(&|p| p.1);
    let mut ata = [0.0f64; 81];
    for (from, to, w) in pairs {
        if !(w.is_finite() && *w > 0.0) {
            continue;
        }
        let a = ns.apply(*from);
        let b = nd.apply(*to);
        let rows = [
            [
                -a[0],
                -a[1],
                -1.0,
                0.0,
                0.0,
                0.0,
                b[0] * a[0],
                b[0] * a[1],
                b[0],
            ],
            [
                0.0,
                0.0,
                0.0,
                -a[0],
                -a[1],
                -1.0,
                b[1] * a[0],
                b[1] * a[1],
                b[1],
            ],
        ];
        for r in &rows {
            for i in 0..9 {
                for j in 0..9 {
                    ata[i * 9 + j] += w * r[i] * r[j];
                }
            }
        }
    }
    let (_, vectors) = linalg::eigen_symmetric(&ata, 9);
    let v = &vectors[0];
    let hn = Homography([v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8]]);
    // Undo the normalisation: nd⁻¹ · hn · ns.
    let h = ns.then(&hn).then(&nd.inverse()?);
    let scale = h.0[8];
    if !(scale.is_finite() && scale.abs() > 1e-15) {
        return None;
    }
    let out = Homography(h.0.map(|v| v / scale));
    out.0.iter().all(|v| v.is_finite()).then_some(out)
}

/// The median of `v` (sorted in place); 0 when empty.
fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1
}

/// A homography fitted robustly (reweighted: samples far from the fit count
/// less, and gross outliers not at all). `pairs` are (from, to, weight).
pub fn robust_homography(pairs: &[Weighted]) -> Option<Homography> {
    let mut h = dlt(pairs)?;
    let mut weights: Vec<f64> = pairs.iter().map(|p| p.2).collect();
    for _ in 0..5 {
        let mut r: Vec<f64> = pairs
            .iter()
            .map(|(a, b, _)| {
                let q = h.apply(*a);
                ((q[0] - b[0]).powi(2) + (q[1] - b[1]).powi(2)).sqrt()
            })
            .collect();
        let scale = (1.4826 * median(&mut r.clone())).max(0.5);
        for (i, ri) in r.iter_mut().enumerate() {
            // Huber, then nothing past six spreads.
            let k = 1.5 * scale;
            let robust = if *ri <= k {
                1.0
            } else if *ri <= 6.0 * scale {
                k / *ri
            } else {
                0.0
            };
            weights[i] = pairs[i].2 * robust;
        }
        let again: Vec<Weighted> = pairs
            .iter()
            .zip(&weights)
            .map(|(p, w)| (p.0, p.1, *w))
            .collect();
        h = dlt(&again)?;
    }
    Some(h)
}

/// How the left-over grid is laid: its first node, the gap between nodes,
/// and how many there are each way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub origin: [f64; 2],
    pub step: f64,
    pub cols: usize,
    pub rows: usize,
}

impl Grid {
    /// A grid with nodes `step` apart covering `[x0, x1] × [y0, y1]`.
    pub fn covering(x0: f64, y0: f64, x1: f64, y1: f64, step: f64) -> Grid {
        let cols = (((x1 - x0) / step).ceil() as usize + 1).max(2);
        let rows = (((y1 - y0) / step).ceil() as usize + 1).max(2);
        Grid {
            origin: [x0, y0],
            step,
            cols,
            rows,
        }
    }

    fn node(&self, i: usize, j: usize) -> [f64; 2] {
        [
            self.origin[0] + i as f64 * self.step,
            self.origin[1] + j as f64 * self.step,
        ]
    }
}

/// One correspondence: from, to, and its spread (how far `to` may be off).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pair {
    pub from: [f64; 2],
    pub to: [f64; 2],
    pub spread: f64,
}

/// The fitted map.
#[derive(Clone, Debug)]
pub struct SmoothMap {
    pub base: Homography,
    pub grid: Grid,
    /// The left-over at each node, row by row.
    left: Vec<[f64; 2]>,
    /// Whether each node had samples of its own (before the fill).
    pub known: Vec<bool>,
    /// The fit's error on its own samples (RMS, in `to`'s units), outliers
    /// left out.
    pub rms: f64,
    /// The share of the samples left out as outliers.
    pub outliers: f64,
}

/// How a map is fitted.
#[derive(Clone, Copy, Debug)]
pub struct FitSettings {
    /// The fewest samples a node needs to stand on its own.
    pub min_samples: usize,
    /// A sample this far (in `to`'s units) from its node's first fit, and
    /// more than `trim_spreads` of the node's spread, is an outlier.
    pub trim: f64,
    pub trim_spreads: f64,
    /// A node this far from its neighbours' median is an outlier itself.
    pub node_outlier: f64,
}

impl Default for FitSettings {
    fn default() -> Self {
        FitSettings {
            min_samples: 24,
            trim: 3.0,
            trim_spreads: 3.5,
            node_outlier: 3.0,
        }
    }
}

/// The local weighted linear fit at `centre` of (offset, value, weight):
/// the value there, or None if too little.
fn local_linear(items: &[Weighted]) -> Option<[f64; 2]> {
    // Normal equations of v ≈ a + b·dx + c·dy.
    let mut m = [0.0f64; 9];
    let mut rx = [0.0f64; 3];
    let mut ry = [0.0f64; 3];
    for (d, v, w) in items {
        let basis = [1.0, d[0], d[1]];
        for i in 0..3 {
            for j in 0..3 {
                m[i * 3 + j] += w * basis[i] * basis[j];
            }
            rx[i] += w * basis[i] * v[0];
            ry[i] += w * basis[i] * v[1];
        }
    }
    if m[0] <= 0.0 {
        return None;
    }
    // Slightly damped slopes, so a lopsided patch (an edge) stays sane.
    m[4] += 1e-6 * m[0];
    m[8] += 1e-6 * m[0];
    let l = linalg::cholesky(&m, 3)?;
    let ax = linalg::cholesky_solve(&l, 3, &rx);
    let ay = linalg::cholesky_solve(&l, 3, &ry);
    let out = [ax[0], ay[0]];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

impl SmoothMap {
    /// Fit `pairs` over `grid`. None with too few samples for a homography.
    pub fn fit(pairs: &[Pair], grid: Grid, s: &FitSettings) -> Option<SmoothMap> {
        if pairs.len() < 50 {
            return None;
        }
        // The homography from an even subsample (at most 40 000).
        let stride = (pairs.len() / 40_000).max(1);
        let weight = |p: &Pair| 1.0 / (p.spread * p.spread + 0.25);
        let sub: Vec<Weighted> = pairs
            .iter()
            .step_by(stride)
            .map(|p| (p.from, p.to, weight(p)))
            .collect();
        let base = robust_homography(&sub)?;
        // Each sample's left-over, binned by cell.
        let (cols, rows) = (grid.cols, grid.rows);
        let cell_of = |p: [f64; 2]| -> Option<(usize, usize)> {
            let fx = ((p[0] - grid.origin[0]) / grid.step).floor();
            let fy = ((p[1] - grid.origin[1]) / grid.step).floor();
            (fx >= -1.0 && fy >= -1.0 && fx < cols as f64 && fy < rows as f64)
                .then_some(((fx + 1.0) as usize, (fy + 1.0) as usize))
        };
        let bins_w = cols + 1;
        let mut bins: Vec<Vec<u32>> = vec![Vec::new(); bins_w * (rows + 1)];
        let mut left_of: Vec<[f64; 2]> = Vec::with_capacity(pairs.len());
        for (k, p) in pairs.iter().enumerate() {
            let q = base.apply(p.from);
            left_of.push([p.to[0] - q[0], p.to[1] - q[1]]);
            if let Some((cx, cy)) = cell_of(p.from) {
                bins[cy * bins_w + cx].push(k as u32);
            }
        }
        let reach = 1.5 * grid.step;
        let mut left = vec![[0.0f64; 2]; cols * rows];
        let mut known = vec![false; cols * rows];
        let mut items: Vec<Weighted> = Vec::new();
        let mut kept_of: Vec<u32> = Vec::new();
        let mut trimmed = 0usize;
        let mut counted = 0usize;
        for j in 0..rows {
            for i in 0..cols {
                let node = grid.node(i, j);
                items.clear();
                kept_of.clear();
                // Bins i-1..=i+2 hold cells (i-2)..(i+1) of the grid.
                for by in j.saturating_sub(1)..(j + 3).min(rows + 1) {
                    for bx in i.saturating_sub(1)..(i + 3).min(cols + 1) {
                        for &k in &bins[by * bins_w + bx] {
                            let p = &pairs[k as usize];
                            let d = [p.from[0] - node[0], p.from[1] - node[1]];
                            let w = (1.0 - d[0].abs() / reach).max(0.0)
                                * (1.0 - d[1].abs() / reach).max(0.0);
                            if w > 0.0 {
                                items.push((d, left_of[k as usize], w * weight(p)));
                                kept_of.push(k);
                            }
                        }
                    }
                }
                if items.len() < s.min_samples {
                    continue;
                }
                let Some(first) = local_linear(&items) else {
                    continue;
                };
                // Trim: far from the first fit, past both limits.
                let mut spreads: Vec<f64> =
                    kept_of.iter().map(|&k| pairs[k as usize].spread).collect();
                let spread = median(&mut spreads).max(0.3);
                let limit = s.trim.max(s.trim_spreads * spread);
                let before = items.len();
                items.retain(|(_, v, _)| {
                    ((v[0] - first[0]).powi(2) + (v[1] - first[1]).powi(2)).sqrt() <= limit
                });
                trimmed += before - items.len();
                counted += before;
                if items.len() < s.min_samples {
                    continue;
                }
                if let Some(v) = local_linear(&items) {
                    left[j * cols + i] = v;
                    known[j * cols + i] = true;
                }
            }
        }
        // A node far from its known neighbours' median is an outlier.
        let mut keep = known.clone();
        for j in 0..rows {
            for i in 0..cols {
                if !known[j * cols + i] {
                    continue;
                }
                let mut xs = Vec::new();
                let mut ys = Vec::new();
                for dj in -1i32..=1 {
                    for di in -1i32..=1 {
                        let (ni, nj) = (i as i32 + di, j as i32 + dj);
                        if (di, dj) == (0, 0)
                            || ni < 0
                            || nj < 0
                            || ni >= cols as i32
                            || nj >= rows as i32
                        {
                            continue;
                        }
                        let k = nj as usize * cols + ni as usize;
                        if known[k] {
                            xs.push(left[k][0]);
                            ys.push(left[k][1]);
                        }
                    }
                }
                if xs.len() >= 3 {
                    let m = [median(&mut xs), median(&mut ys)];
                    let v = left[j * cols + i];
                    if ((v[0] - m[0]).powi(2) + (v[1] - m[1]).powi(2)).sqrt() > s.node_outlier {
                        keep[j * cols + i] = false;
                    }
                }
            }
        }
        let known = keep;
        fill(&mut left, &known, cols, rows);
        let mut map = SmoothMap {
            base,
            grid,
            left,
            known,
            rms: 0.0,
            outliers: trimmed as f64 / counted.max(1) as f64,
        };
        // Its error on its own samples (a subsample), outliers left out.
        let (mut sum, mut n) = (0.0, 0usize);
        for p in pairs.iter().step_by(stride) {
            if let Some(q) = map.eval(p.from) {
                let e = (q[0] - p.to[0]).powi(2) + (q[1] - p.to[1]).powi(2);
                if e.sqrt() <= s.trim.max(s.trim_spreads * p.spread) {
                    sum += e;
                    n += 1;
                }
            }
        }
        map.rms = (sum / n.max(1) as f64).sqrt();
        Some(map)
    }

    /// The left-over at grid position (`gx`, `gy`) (in nodes), Catmull-Rom
    /// between nodes, the edge's past the grid.
    fn left_at(&self, gx: f64, gy: f64) -> [f64; 2] {
        let (cols, rows) = (self.grid.cols, self.grid.rows);
        let gx = gx.clamp(0.0, (cols - 1) as f64);
        let gy = gy.clamp(0.0, (rows - 1) as f64);
        let i = (gx.floor() as usize).min(cols - 2);
        let j = (gy.floor() as usize).min(rows - 2);
        let (tx, ty) = (gx - i as f64, gy - j as f64);
        let node = |a: i64, b: i64| {
            let a = a.clamp(0, cols as i64 - 1) as usize;
            let b = b.clamp(0, rows as i64 - 1) as usize;
            self.left[b * cols + a]
        };
        let cr = |p0: f64, p1: f64, p2: f64, p3: f64, t: f64| {
            0.5 * (2.0 * p1
                + (-p0 + p2) * t
                + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
                + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t)
        };
        let mut out = [0.0; 2];
        for (k, o) in out.iter_mut().enumerate() {
            let mut col = [0.0; 4];
            for (m, c) in col.iter_mut().enumerate() {
                let b = j as i64 - 1 + m as i64;
                *c = cr(
                    node(i as i64 - 1, b)[k],
                    node(i as i64, b)[k],
                    node(i as i64 + 1, b)[k],
                    node(i as i64 + 2, b)[k],
                    tx,
                );
            }
            *o = cr(col[0], col[1], col[2], col[3], ty);
        }
        out
    }

    /// Where `p` maps to; None past the base homography's horizon.
    pub fn eval(&self, p: [f64; 2]) -> Option<[f64; 2]> {
        let (q, w) = self.base.apply_w(p);
        if !(w > 1e-9 && q.iter().all(|v| v.is_finite())) {
            return None;
        }
        let gx = (p[0] - self.grid.origin[0]) / self.grid.step;
        let gy = (p[1] - self.grid.origin[1]) / self.grid.step;
        let l = self.left_at(gx, gy);
        Some([q[0] + l[0], q[1] + l[1]])
    }

    /// The share of the grid's nodes that had samples of their own.
    pub fn known_share(&self) -> f64 {
        self.known.iter().filter(|k| **k).count() as f64 / self.known.len().max(1) as f64
    }
}

/// Fill the unknown nodes of `v` from the known ones: first outward, each
/// the mean of its filled neighbours, then relaxed to the harmonic fill
/// (each the mean of its four neighbours), which never goes past the values
/// around it.
fn fill(v: &mut [[f64; 2]], known: &[bool], cols: usize, rows: usize) {
    if !known.iter().any(|k| *k) {
        v.iter_mut().for_each(|x| *x = [0.0, 0.0]);
        return;
    }
    let mut done = known.to_vec();
    let neighbours = |i: usize, j: usize| {
        let mut out = Vec::with_capacity(4);
        if i > 0 {
            out.push(j * cols + i - 1);
        }
        if i + 1 < cols {
            out.push(j * cols + i + 1);
        }
        if j > 0 {
            out.push((j - 1) * cols + i);
        }
        if j + 1 < rows {
            out.push((j + 1) * cols + i);
        }
        out
    };
    loop {
        let mut next = Vec::new();
        for j in 0..rows {
            for i in 0..cols {
                let k = j * cols + i;
                if done[k] {
                    continue;
                }
                let around: Vec<usize> =
                    neighbours(i, j).into_iter().filter(|n| done[*n]).collect();
                if !around.is_empty() {
                    let n = around.len() as f64;
                    let s = around
                        .iter()
                        .fold([0.0, 0.0], |a, &m| [a[0] + v[m][0] / n, a[1] + v[m][1] / n]);
                    next.push((k, s));
                }
            }
        }
        if next.is_empty() {
            break;
        }
        for (k, s) in next {
            v[k] = s;
            done[k] = true;
        }
    }
    // Relax the filled ones (Gauss-Seidel on Laplace's equation).
    let unknown: Vec<(usize, usize)> = (0..rows)
        .flat_map(|j| (0..cols).map(move |i| (i, j)))
        .filter(|(i, j)| !known[j * cols + i])
        .collect();
    for _ in 0..300 {
        let mut moved = 0.0f64;
        for &(i, j) in &unknown {
            let around = neighbours(i, j);
            let n = around.len() as f64;
            let s = around
                .iter()
                .fold([0.0, 0.0], |a, &m| [a[0] + v[m][0] / n, a[1] + v[m][1] / n]);
            let k = j * cols + i;
            moved = moved.max((s[0] - v[k][0]).abs().max((s[1] - v[k][1]).abs()));
            v[k] = s;
        }
        if moved < 1e-4 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dlt_recovers_a_homography_and_the_unit_square_goes_to_its_quad() {
        let quad = [
            [100.0, 80.0],
            [900.0, 120.0],
            [870.0, 640.0],
            [130.0, 600.0],
        ];
        let h = Homography::from_unit_square(&quad).unwrap();
        for (u, q) in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]
            .iter()
            .zip(&quad)
        {
            let p = h.apply(*u);
            assert!(
                (p[0] - q[0]).abs() < 1e-6 && (p[1] - q[1]).abs() < 1e-6,
                "{p:?} {q:?}"
            );
        }
        let back = h.inverse().unwrap();
        let p = back.apply(h.apply([0.3, 0.7]));
        assert!((p[0] - 0.3).abs() < 1e-9 && (p[1] - 0.7).abs() < 1e-9);
    }

    #[test]
    fn a_smooth_map_fits_through_noise_holes_and_outliers() {
        // A homography plus a bow, sampled densely with noise, a hole and
        // 5% wild readings.
        let truth = |p: [f64; 2]| {
            let h = Homography([1.1, 0.05, 20.0, -0.03, 0.95, 10.0, 1e-5, -2e-5, 1.0]);
            let q = h.apply(p);
            [q[0], q[1] + 12.0 * ((p[0] - 400.0) / 400.0).powi(2)]
        };
        let mut seed = 7u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut pairs = Vec::new();
        for y in (0..600).step_by(2) {
            for x in (0..800).step_by(2) {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                if (300.0..380.0).contains(&p[0]) && (250.0..330.0).contains(&p[1]) {
                    continue;
                }
                let mut q = truth(p);
                q[0] += (rnd() - 0.5) * 3.0;
                q[1] += (rnd() - 0.5) * 3.0;
                if rnd() < 0.05 {
                    q[0] += 200.0 * (rnd() - 0.5);
                }
                pairs.push(Pair {
                    from: p,
                    to: q,
                    spread: 0.9,
                });
            }
        }
        let grid = Grid::covering(0.0, 0.0, 800.0, 600.0, 24.0);
        let map = SmoothMap::fit(&pairs, grid, &FitSettings::default()).unwrap();
        let mut worst = 0.0f64;
        for y in (10..590).step_by(13) {
            for x in (10..790).step_by(13) {
                let p = [x as f64, y as f64];
                let (a, b) = (map.eval(p).unwrap(), truth(p));
                worst = worst.max(((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt());
            }
        }
        assert!(worst < 0.6, "worst error {worst}");
        assert!(
            map.outliers > 0.02 && map.outliers < 0.1,
            "{}",
            map.outliers
        );
    }
}
