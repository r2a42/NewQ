//! From what the camera saw of each projector to what each display needs:
//!
//! 1. Each projector's maps, both ways: camera to projector (`F`, for the
//!    mesh) and projector to camera (`G`, for the blend map), fitted from its
//!    readings (`fit.rs`): nothing is inverted.
//! 2. The canvas: the region of the camera's picture the one picture fills.
//!    The largest upright rectangle inside the projectors' lit areas taken
//!    together (holes in a lit area, such as an occluded patch, are filled
//!    first), or four corners the user dragged on the camera still.
//! 3. Each projector's share of the light at each camera point:
//!    `r_k / Σ r_i`, where `r_k` grows with how far inside its own picture's
//!    edges (in its own pixels) the point lands (`Fitted::weight`). So the
//!    shares add up to one everywhere, fall smoothly to nothing at each
//!    projector's edge, and an overlap of any shape (a curved screen,
//!    projectors at angles) is blended across its whole width.
//! 4. Per projector: its part of the picture (the box of the canvas it has a
//!    share of), a mesh over that part (canvas point to camera point to
//!    projector pixel, at the mesh's full 33 × 33), checked for folds on the
//!    drawn shape, and its blend map (projector pixel to camera point to
//!    share).

use super::decode::Decoded;
use super::fit::{FitSettings, Grid, Homography, Pair, SmoothMap};
use crate::blend::{BlendMap, MAP_MOST};
use crate::mesh::{MAX_LINES, Mesh};

/// The camera's corners of the canvas: top left, top right, bottom right,
/// bottom left, in camera pixels.
pub type Quad = [[f64; 2]; 4];

/// Where the canvas is in the camera's picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CanvasChoice {
    /// The largest upright rectangle inside the lit area.
    Largest,
    /// Four corners the user placed.
    Corners(Quad),
}

/// How the result is made.
#[derive(Clone, Copy, Debug)]
pub struct SolveSettings {
    pub canvas: CanvasChoice,
    /// Mesh lines each way (`mesh::MAX_LINES` by default).
    pub mesh_lines: usize,
    /// Blend map columns (its rows follow the projector's shape).
    pub map_cols: usize,
    /// The fewest readings for a projector to count as seen.
    pub min_samples: usize,
}

impl Default for SolveSettings {
    fn default() -> Self {
        SolveSettings {
            canvas: CanvasChoice::Largest,
            mesh_lines: MAX_LINES,
            map_cols: 80,
            min_samples: 2000,
        }
    }
}

/// One projector's input: its name (for the words) and what was read.
pub struct ProjectorIn<'a> {
    pub name: String,
    pub decoded: &'a Decoded,
}

/// One projector's maps (both ways) and pixels.
#[derive(Clone, Debug)]
pub struct Fitted {
    pub to_projector: SmoothMap,
    pub to_camera: SmoothMap,
    pub pixels: (u32, u32),
    /// How far each place of its picture is from the nearest stretch of its
    /// edge that lands inside the canvas (`edges_in`), on a grid
    /// `EDGE_CELL` pixels apart; None until the canvas is known, or when no
    /// edge of it is inside the canvas (it is alone there).
    pub edge: Option<EdgeField>,
}

/// The gap between the edge field's points, in projector pixels.
const EDGE_CELL: f64 = 4.0;
/// How far past the canvas (as a share of it) an overlap's edge is still
/// seeded.
const SEED_MARGIN: f64 = 0.08;

/// Distances on a grid (`cols × rows`, `EDGE_CELL` apart), in pixels.
#[derive(Clone, Debug)]
pub struct EdgeField {
    cols: usize,
    rows: usize,
    d: Vec<f64>,
}

impl EdgeField {
    fn at(&self, p: [f64; 2]) -> f64 {
        let gx = (p[0] / EDGE_CELL).clamp(0.0, (self.cols - 1) as f64);
        let gy = (p[1] / EDGE_CELL).clamp(0.0, (self.rows - 1) as f64);
        let i = (gx.floor() as usize).min(self.cols - 2);
        let j = (gy.floor() as usize).min(self.rows - 2);
        let (tx, ty) = (gx - i as f64, gy - j as f64);
        let v = |a: usize, b: usize| self.d[b * self.cols + a];
        let top = v(i, j) * (1.0 - tx) + v(i + 1, j) * tx;
        let bottom = v(i, j + 1) * (1.0 - tx) + v(i + 1, j + 1) * tx;
        top * (1.0 - ty) + bottom * ty
    }
}

/// The squared distance transform of one line (Felzenszwalb and
/// Huttenlocher): `f` holds 0 at seeds and a large number elsewhere.
fn edt_line(f: &[f64]) -> Vec<f64> {
    let n = f.len();
    let mut d = vec![0.0; n];
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f64; n + 1];
    let mut k = 0usize;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let mut s;
        loop {
            let p = v[k];
            s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2.0 * (q - p) as f64);
            // z[0] is minus infinity, so k never goes below 0.
            if s <= z[k] {
                k -= 1;
            } else {
                break;
            }
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = f64::INFINITY;
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate() {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let p = v[k];
        *out = (q as f64 - p as f64).powi(2) + f[p];
    }
    d
}

impl Fitted {
    /// The edge field for a canvas whose inverse is `from_camera` (camera
    /// to the unit square): seeded where its picture's edge lands inside.
    pub fn edges_in(&mut self, from_camera: &Homography) {
        let (w, h) = (self.pixels.0 as f64, self.pixels.1 as f64);
        let cols = (w / EDGE_CELL).ceil() as usize + 1;
        let rows = (h / EDGE_CELL).ceil() as usize + 1;
        const FAR: f64 = 1e12;
        let mut f = vec![FAR; cols * rows];
        let mut seeds = 0;
        // Its four edges' points (grid indices): top, bottom, left, right.
        let edges: [Vec<(usize, usize)>; 4] = [
            (0..cols).map(|i| (i, 0)).collect(),
            (0..cols).map(|i| (i, rows - 1)).collect(),
            (0..rows).map(|j| (0, j)).collect(),
            (0..rows).map(|j| (cols - 1, j)).collect(),
        ];
        // Where each lands in the canvas (unit square), if anywhere.
        let place = |(i, j): (usize, usize)| {
            let p = [(i as f64 * EDGE_CELL).min(w), (j as f64 * EDGE_CELL).min(h)];
            self.to_camera.eval(p).map(|c| from_camera.apply(c))
        };
        let within =
            |q: [f64; 2], m: f64| (-m..=1.0 + m).contains(&q[0]) && (-m..=1.0 + m).contains(&q[1]);
        for edge in &edges {
            let places: Vec<Option<[f64; 2]>> = edge.iter().map(|&g| place(g)).collect();
            // An edge that crosses the canvas is an overlap's edge: it is
            // seeded inside, and a little past the canvas's own edge too, so
            // the field (and the blend map sampled from it) is smooth there.
            let crosses = places
                .iter()
                .filter(|q| q.is_some_and(|q| within(q, 0.0)))
                .count()
                >= 2;
            if !crosses {
                continue;
            }
            for (&(i, j), q) in edge.iter().zip(&places) {
                if q.is_some_and(|q| within(q, SEED_MARGIN)) {
                    f[j * cols + i] = 0.0;
                    seeds += 1;
                }
            }
        }
        if seeds == 0 {
            self.edge = None;
            return;
        }
        // Rows, then columns.
        for j in 0..rows {
            let line = edt_line(&f[j * cols..(j + 1) * cols]);
            f[j * cols..(j + 1) * cols].copy_from_slice(&line);
        }
        for i in 0..cols {
            let col: Vec<f64> = (0..rows).map(|j| f[j * cols + i]).collect();
            for (j, v) in edt_line(&col).into_iter().enumerate() {
                f[j * cols + i] = v;
            }
        }
        self.edge = Some(EdgeField {
            cols,
            rows,
            d: f.into_iter().map(|v| v.sqrt() * EDGE_CELL).collect(),
        });
    }

    /// Its weight at camera point `c` (see `shares`): 0 outside its
    /// picture (half a pixel's grace), else the square of how far it is
    /// from the nearest stretch of its edge inside the canvas (1 with none:
    /// it is alone).
    pub fn weight(&self, c: [f64; 2]) -> f64 {
        let Some(p) = self.to_projector.eval(c) else {
            return 0.0;
        };
        let (w, h) = (self.pixels.0 as f64, self.pixels.1 as f64);
        if p[0] < -0.5 || p[1] < -0.5 || p[0] > w + 0.5 || p[1] > h + 0.5 {
            return 0.0;
        }
        match &self.edge {
            Some(e) => e.at(p).powi(2),
            None => 1.0,
        }
    }
}

/// What a projector gets.
#[derive(Clone, Debug)]
pub struct ProjectorOut {
    /// Its place in the input.
    pub index: usize,
    pub name: String,
    /// Its part of the picture (left, top, width, height, as fractions).
    pub part: [f32; 4],
    pub mesh: Mesh,
    pub blend: BlendMap,
    /// Its picture's edge as the camera saw it (camera pixels, closed).
    pub outline: Vec<[f64; 2]>,
    /// The fit's error on its readings, in its pixels (RMS).
    pub rms: f64,
    /// Readings used, and the share left out as outliers.
    pub readings: usize,
    pub outliers: f64,
    /// Whether the mesh had to be smoothed to keep it from folding.
    pub smoothed: bool,
    pub fitted: Fitted,
}

/// The result.
#[derive(Clone, Debug)]
pub struct Solved {
    pub camera: (u32, u32),
    pub canvas: Quad,
    pub projectors: Vec<ProjectorOut>,
    /// The inputs the camera didn't see (index, words).
    pub unseen: Vec<(usize, String)>,
    /// How many projectors light each cell of the camera's picture
    /// (`COVER_CELL` pixels a side), for the result view's overlap.
    pub cover: Vec<u8>,
    pub cover_size: (usize, usize),
    /// A size for the picture the projectors share, in pixels: the canvas's
    /// shape at about the projectors' own pixel size.
    pub picture: (u32, u32),
    /// The result in words, a line each.
    pub words: Vec<String>,
}

/// The size of a cell of the coverage grid, in camera pixels.
pub const COVER_CELL: usize = 8;

/// Each projector's share at camera point `c` (indexed as `fits`).
pub fn shares(fits: &[&Fitted], c: [f64; 2]) -> Vec<f64> {
    let r: Vec<f64> = fits.iter().map(|f| f.weight(c)).collect();
    let sum: f64 = r.iter().sum();
    if sum > 0.0 {
        return r.iter().map(|v| v / sum).collect();
    }
    // On edges that meet (each weight 0): shared evenly by those there.
    let there: Vec<bool> = fits
        .iter()
        .map(|f| {
            f.to_projector.eval(c).is_some_and(|p| {
                let (w, h) = (f.pixels.0 as f64, f.pixels.1 as f64);
                p[0] >= -0.5 && p[1] >= -0.5 && p[0] <= w + 0.5 && p[1] <= h + 0.5
            })
        })
        .collect();
    let n = there.iter().filter(|t| **t).count().max(1) as f64;
    there
        .iter()
        .map(|t| if *t { 1.0 / n } else { 0.0 })
        .collect()
}

/// The largest upright rectangle of `true` cells in a `cols × rows` grid:
/// (left, top, right, bottom) in cells, right and bottom exclusive.
pub fn largest_rectangle(cells: &[bool], cols: usize, rows: usize) -> Option<[usize; 4]> {
    let mut heights = vec![0usize; cols];
    let mut best: Option<([usize; 4], usize)> = None;
    for y in 0..rows {
        for x in 0..cols {
            heights[x] = if cells[y * cols + x] {
                heights[x] + 1
            } else {
                0
            };
        }
        // Largest rectangle under the histogram, by a stack.
        let mut stack: Vec<usize> = Vec::new();
        for x in 0..=cols {
            let h = if x < cols { heights[x] } else { 0 };
            while let Some(&top) = stack.last() {
                if heights[top] <= h {
                    break;
                }
                stack.pop();
                let height = heights[top];
                let left = stack.last().map_or(0, |l| l + 1);
                let area = height * (x - left);
                if best.is_none_or(|(_, a)| area > a) {
                    best = Some(([left, y + 1 - height, x, y + 1], area));
                }
            }
            stack.push(x);
        }
    }
    best.filter(|(_, a)| *a > 0).map(|(r, _)| r)
}

/// A projector's lit cells (`COVER_CELL` a side), with holes inside filled
/// (an occluded patch, a dark spot): cells the camera's border can't be
/// reached from without crossing lit cells.
fn lit_cells(d: &Decoded, cols: usize, rows: usize) -> Vec<bool> {
    let (cw, ch) = (d.camera.0 as usize, d.camera.1 as usize);
    let mut count = vec![0u32; cols * rows];
    for y in 0..ch {
        for x in 0..cw {
            if d.lit[y * cw + x] {
                count[(y / COVER_CELL).min(rows - 1) * cols + (x / COVER_CELL).min(cols - 1)] += 1;
            }
        }
    }
    let full = (COVER_CELL * COVER_CELL) as u32;
    let lit: Vec<bool> = count.iter().map(|c| *c * 2 >= full).collect();
    // Flood the unlit cells from the border; what isn't reached is a hole.
    let mut outside = vec![false; cols * rows];
    let mut todo: Vec<usize> = (0..cols * rows)
        .filter(|&k| {
            let (x, y) = (k % cols, k / cols);
            (x == 0 || y == 0 || x == cols - 1 || y == rows - 1) && !lit[k]
        })
        .collect();
    for &k in &todo {
        outside[k] = true;
    }
    while let Some(k) = todo.pop() {
        let (x, y) = (k % cols, k / cols);
        let mut go = |n: usize| {
            if !lit[n] && !outside[n] {
                outside[n] = true;
                todo.push(n);
            }
        };
        if x > 0 {
            go(k - 1);
        }
        if x + 1 < cols {
            go(k + 1);
        }
        if y > 0 {
            go(k - cols);
        }
        if y + 1 < rows {
            go(k + cols);
        }
    }
    outside.iter().map(|o| !o).collect()
}

/// Fit a projector's maps both ways from its readings.
pub fn fit_projector(d: &Decoded) -> Option<Fitted> {
    let (cw, ch) = (d.camera.0 as f64, d.camera.1 as f64);
    let (pw, ph) = (d.projector.0 as f64, d.projector.1 as f64);
    let to_projector: Vec<Pair> = d
        .samples
        .iter()
        .map(|s| Pair {
            from: [s.cam[0] as f64, s.cam[1] as f64],
            to: [s.proj[0] as f64, s.proj[1] as f64],
            spread: s.spread as f64,
        })
        .collect();
    let to_camera: Vec<Pair> = to_projector
        .iter()
        .map(|p| Pair {
            from: p.to,
            to: p.from,
            spread: p.spread,
        })
        .collect();
    let settings = FitSettings::default();
    let f = SmoothMap::fit(
        &to_projector,
        Grid::covering(0.0, 0.0, cw, ch, cw.max(ch) / 80.0),
        &settings,
    )?;
    // The other way the projector's pixels are spread over fewer camera
    // pixels (or more): the trims are in camera pixels.
    let g = SmoothMap::fit(
        &to_camera,
        Grid::covering(0.0, 0.0, pw, ph, pw.max(ph) / 80.0),
        &settings,
    )?;
    Some(Fitted {
        to_projector: f,
        to_camera: g,
        pixels: d.projector,
        edge: None,
    })
}

/// Whether every cell of the drawn mesh (each mesh cell cut in 4 × 4, through
/// `Mesh::eval`, as the shader draws it) turns the same way as the first.
pub fn folds(mesh: &Mesh, aspect: f64) -> usize {
    let n = (mesh.cols() - 1) * 4;
    let m = (mesh.rows() - 1) * 4;
    let at = |i: usize, j: usize| {
        let p = mesh.eval(i as f32 / n as f32, j as f32 / m as f32);
        [p[0] as f64 * aspect, p[1] as f64]
    };
    let mut sign = 0.0f64;
    let mut folded = 0;
    for j in 0..m {
        for i in 0..n {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            let cross = |o: [f64; 2], p: [f64; 2], q: [f64; 2]| {
                (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0])
            };
            for s in [cross(a, b, d), cross(c, d, b)] {
                if sign == 0.0 {
                    sign = s.signum();
                }
                if s * sign <= 0.0 {
                    folded += 1;
                }
            }
        }
    }
    folded
}

/// Solve all the projectors.
pub fn solve(inputs: &[ProjectorIn], s: &SolveSettings) -> Result<Solved, String> {
    let camera = inputs
        .iter()
        .map(|p| p.decoded.camera)
        .find(|c| c.0 > 0 && c.1 > 0)
        .ok_or_else(|| "Nothing was captured.".to_string())?;
    let mut unseen = Vec::new();
    let mut fitted: Vec<(usize, Fitted)> = Vec::new();
    for (i, p) in inputs.iter().enumerate() {
        let d = p.decoded;
        if d.camera != camera || d.samples.len() < s.min_samples || d.lit.is_empty() {
            unseen.push((
                i,
                format!(
                    "The camera didn't see {}: it barely changed when {} went from black to \
                     white. Check that it is on, showing NewQ's window, and in the camera's view.",
                    p.name, p.name
                ),
            ));
            continue;
        }
        match fit_projector(d) {
            Some(f) => fitted.push((i, f)),
            None => unseen.push((
                i,
                format!(
                    "{} was seen, but its stripes couldn't be read well enough to fit. Check \
                     the camera's focus and that nothing moved.",
                    p.name
                ),
            )),
        }
    }
    if fitted.is_empty() {
        return Err(match unseen.first() {
            Some((_, w)) if unseen.len() == 1 => w.clone(),
            _ => "The camera didn't see any of the projectors. Check that they are on, \
                  showing NewQ's windows, and in the camera's view."
                .into(),
        });
    }
    // The lit area, cell by cell.
    let (cols, rows) = (
        (camera.0 as usize).div_ceil(COVER_CELL),
        (camera.1 as usize).div_ceil(COVER_CELL),
    );
    let lit: Vec<Vec<bool>> = fitted
        .iter()
        .map(|(i, _)| lit_cells(inputs[*i].decoded, cols, rows))
        .collect();
    let union: Vec<bool> = (0..cols * rows).map(|k| lit.iter().any(|l| l[k])).collect();
    let cover: Vec<u8> = (0..cols * rows)
        .map(|k| lit.iter().filter(|l| l[k]).count() as u8)
        .collect();
    let canvas: Quad = match s.canvas {
        CanvasChoice::Corners(q) => q,
        CanvasChoice::Largest => {
            // One cell in from the lit area's edge, which the camera sees
            // blurred.
            let inner: Vec<bool> = (0..cols * rows)
                .map(|k| {
                    let (x, y) = (k % cols, k / cols);
                    union[k]
                        && x > 0
                        && y > 0
                        && x + 1 < cols
                        && y + 1 < rows
                        && union[k - 1]
                        && union[k + 1]
                        && union[k - cols]
                        && union[k + cols]
                })
                .collect();
            let [l, t, r, b] = largest_rectangle(&inner, cols, rows)
                .ok_or_else(|| "The lit area is too small to hold a picture.".to_string())?;
            let c = COVER_CELL as f64;
            let (x0, y0, x1, y1) = (l as f64 * c, t as f64 * c, r as f64 * c, b as f64 * c);
            [[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
        }
    };
    let to_camera = Homography::from_unit_square(&canvas)
        .ok_or_else(|| "The canvas's corners don't make a shape.".to_string())?;
    let from_camera = to_camera
        .inverse()
        .ok_or_else(|| "The canvas's corners don't make a shape.".to_string())?;
    for (_, f) in fitted.iter_mut() {
        f.edges_in(&from_camera);
    }
    let all: Vec<&Fitted> = fitted.iter().map(|(_, f)| f).collect();
    // The picture's size: the canvas at about the projectors' pixel size
    // (projector pixels per camera pixel, at the canvas's middle).
    let middle = to_camera.apply([0.5, 0.5]);
    let scale = {
        let mut v = Vec::new();
        for f in &all {
            if let (Some(a), Some(b)) = (
                f.to_projector.eval(middle),
                f.to_projector.eval([middle[0] + 10.0, middle[1]]),
            ) {
                v.push(((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt() / 10.0);
            }
        }
        if v.is_empty() {
            1.0
        } else {
            v.iter().sum::<f64>() / v.len() as f64
        }
    };
    let side = |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
    let wide = 0.5 * (side(canvas[0], canvas[1]) + side(canvas[3], canvas[2])) * scale;
    let high = 0.5 * (side(canvas[0], canvas[3]) + side(canvas[1], canvas[2])) * scale;
    let picture = (
        ((wide.round() as u32).clamp(16, 16384) + 1) & !1,
        ((high.round() as u32).clamp(16, 16384) + 1) & !1,
    );
    let mut projectors = Vec::new();
    let mut words = Vec::new();
    for (k, (index, f)) in fitted.iter().enumerate() {
        let name = inputs[*index].name.clone();
        let (pw, ph) = (f.pixels.0 as f64, f.pixels.1 as f64);
        // Its part: the box of the canvas where it has a share.
        const N: usize = 128;
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for j in 0..=N {
            for i in 0..=N {
                let q = [i as f64 / N as f64, j as f64 / N as f64];
                let c = to_camera.apply(q);
                if shares(&all, c)[k] > 0.0 {
                    x0 = x0.min(q[0]);
                    y0 = y0.min(q[1]);
                    x1 = x1.max(q[0]);
                    y1 = y1.max(q[1]);
                }
            }
        }
        if x0 > x1 {
            words.push(format!(
                "{name} lights none of the canvas, so it is left as it is."
            ));
            continue;
        }
        let pad = 1.0 / N as f64;
        let (x0, y0) = ((x0 - pad).max(0.0), (y0 - pad).max(0.0));
        let (x1, y1) = ((x1 + pad).min(1.0), (y1 + pad).min(1.0));
        let part = [x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32];
        // The mesh: part point to canvas to camera to projector pixel.
        let lines = s.mesh_lines.clamp(crate::mesh::MIN_LINES, MAX_LINES);
        let mut mesh = Mesh::grid(lines, lines);
        let mut missing = false;
        for j in 0..lines {
            for i in 0..lines {
                let q = [
                    x0 + mesh.xs[i] as f64 * (x1 - x0),
                    y0 + mesh.ys[j] as f64 * (y1 - y0),
                ];
                match f.to_projector.eval(to_camera.apply(q)) {
                    Some(p) => *mesh.point_mut(i, j) = [(p[0] / pw) as f32, (p[1] / ph) as f32],
                    None => missing = true,
                }
            }
        }
        if missing {
            words.push(format!(
                "{name}: part of its picture would be past the projector's horizon; it is left \
                 as it is."
            ));
            continue;
        }
        let aspect = pw / ph;
        let mut smoothed = false;
        for _ in 0..50 {
            if folds(&mesh, aspect) == 0 {
                break;
            }
            smoothed = true;
            smooth(&mut mesh);
        }
        if folds(&mesh, aspect) > 0 {
            words.push(format!(
                "{name}: its warp folds over itself however it is smoothed; it is left as it is. \
                 Try again with the camera further back, or set the canvas's corners."
            ));
            continue;
        }
        // The blend map: projector pixel to camera to its share.
        let map_cols = s.map_cols.clamp(2, 128);
        let mut map_rows = ((map_cols as f64 * ph / pw).round() as usize).max(2);
        while map_cols * map_rows > MAP_MOST {
            map_rows -= 1;
        }
        let mut values = Vec::with_capacity(map_cols * map_rows);
        for j in 0..map_rows {
            for i in 0..map_cols {
                let p = [
                    i as f64 / (map_cols - 1) as f64 * pw,
                    j as f64 / (map_rows - 1) as f64 * ph,
                ];
                // Past the canvas nothing is drawn, but the map is
                // interpolated across its edge: there it takes the share
                // at the nearest place of the canvas, so the shares inside
                // aren't pulled by edges outside it (another projector's
                // picture ending just past the canvas).
                let v = f.to_camera.eval(p).map_or(0.0, |c| {
                    let q = from_camera.apply(c);
                    let inside = [q[0].clamp(0.0005, 0.9995), q[1].clamp(0.0005, 0.9995)];
                    shares(&all, to_camera.apply(inside))[k]
                });
                values.push(v as f32);
            }
        }
        let blend = BlendMap::new(map_cols, map_rows, &values).expect("sizes in range");
        // Its outline in the camera.
        let mut outline = Vec::new();
        let steps = 32;
        for t in 0..steps * 4 {
            let s = (t % steps) as f64 / steps as f64;
            let p = match t / steps {
                0 => [s * pw, 0.0],
                1 => [pw, s * ph],
                2 => [(1.0 - s) * pw, ph],
                _ => [0.0, (1.0 - s) * ph],
            };
            if let Some(c) = f.to_camera.eval(p) {
                outline.push(c);
            }
        }
        let readings = inputs[*index].decoded.samples.len();
        words.push(format!(
            "{name}: fitted to within {:.1} of its pixels (RMS) over {} readings{}{}.",
            f.to_projector.rms,
            group_thousands(readings),
            if f.to_projector.outliers >= 0.005 {
                format!(
                    ", {:.0}% left out as wrong",
                    f.to_projector.outliers * 100.0
                )
            } else {
                String::new()
            },
            if smoothed {
                "; its warp was smoothed to keep it from folding"
            } else {
                ""
            }
        ));
        projectors.push(ProjectorOut {
            index: *index,
            name,
            part,
            mesh,
            blend,
            outline,
            rms: f.to_projector.rms,
            readings,
            outliers: f.to_projector.outliers,
            smoothed,
            fitted: f.clone(),
        });
    }
    words.extend(unseen.iter().map(|(_, w)| w.clone()));
    if projectors.is_empty() {
        return Err(words.join(" "));
    }
    Ok(Solved {
        camera,
        canvas,
        projectors,
        unseen,
        cover,
        cover_size: (cols, rows),
        picture,
        words,
    })
}

/// 612000 as "612 000".
fn group_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Pull each inner point of `mesh` halfway to its neighbours' mean (the
/// edges stay).
fn smooth(mesh: &mut Mesh) {
    let (c, r) = (mesh.cols(), mesh.rows());
    let old = mesh.points.clone();
    for j in 1..r - 1 {
        for i in 1..c - 1 {
            let n = [
                old[j * c + i - 1],
                old[j * c + i + 1],
                old[(j - 1) * c + i],
                old[(j + 1) * c + i],
            ];
            let m = [
                n.iter().map(|p| p[0]).sum::<f32>() / 4.0,
                n.iter().map(|p| p[1]).sum::<f32>() / 4.0,
            ];
            let p = old[j * c + i];
            mesh.points[j * c + i] = [0.5 * (p[0] + m[0]), 0.5 * (p[1] + m[1])];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_rectangle_is_found() {
        // A plus shape: its bar across is the largest.
        let (cols, rows) = (9, 7);
        let mut cells = vec![false; cols * rows];
        for y in 0..rows {
            for x in 3..6 {
                cells[y * cols + x] = true;
            }
        }
        for y in 2..5 {
            for x in 0..cols {
                cells[y * cols + x] = true;
            }
        }
        assert_eq!(largest_rectangle(&cells, cols, rows), Some([0, 2, 9, 5]));
        assert_eq!(largest_rectangle(&[false; 4], 2, 2), None);
    }

    #[test]
    fn thousands_are_grouped() {
        assert_eq!(group_thousands(612000), "612 000");
        assert_eq!(group_thousands(12), "12");
        assert_eq!(group_thousands(1234567), "1 234 567");
    }

    #[test]
    fn a_folded_mesh_is_found_and_an_even_one_is_not() {
        let mut m = Mesh::grid(5, 5);
        assert_eq!(folds(&m, 16.0 / 9.0), 0);
        *m.point_mut(2, 2) = [0.9, 0.5];
        assert!(folds(&m, 16.0 / 9.0) > 0);
    }
}
