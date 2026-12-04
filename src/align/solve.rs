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
//!    `r_k / Σ r_i`, where `r_k` is the product, over the sides of its
//!    picture that fade (those crossing the canvas in another's light, or
//!    all four), of how far in from that side the point lands, squared
//!    (`Fitted::weight`). So the shares add up to one everywhere, change
//!    smoothly, fall to nothing at each overlap's edge, and an overlap of any
//!    shape (a curved surface, projectors at angles, one inside another) is
//!    blended across its whole width.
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
    /// Which sides of its picture fade (`edges_in`): None until the canvas
    /// is known.
    pub edge: Option<Sides>,
}

/// The sides of a projector's picture its share fades to: top, bottom,
/// left, right.
pub type Sides = [bool; 4];

/// What every weight inside a picture has at least: where faded sides
/// cross, the projectors there share evenly, and continuously.
const SPECK: f64 = 1e-12;

impl Fitted {
    /// Which of its sides fade, for a canvas whose inverse is `from_camera`
    /// (camera to the unit square), with `others` the other projectors: a
    /// side that crosses the canvas in another's light (an overlap's edge);
    /// with none, all four (it is alone, or another lies inside it). So
    /// every projector's weight is in the same units and none jumps.
    pub fn edges_in(&self, from_camera: &Homography, others: &[&Fitted]) -> Sides {
        let (w, h) = (self.pixels.0 as f64, self.pixels.1 as f64);
        const N: usize = 64;
        let side = |k: usize, t: f64| match k {
            0 => [t * w, 0.0],
            1 => [t * w, h],
            2 => [0.0, t * h],
            _ => [w, t * h],
        };
        let lit_by_another = |c: [f64; 2]| {
            others.iter().any(|o| {
                o.to_projector.eval(c).is_some_and(|q| {
                    let (ow, oh) = (o.pixels.0 as f64, o.pixels.1 as f64);
                    q[0] > 0.0 && q[1] > 0.0 && q[0] < ow && q[1] < oh
                })
            })
        };
        let mut sides = [false; 4];
        for (k, s) in sides.iter_mut().enumerate() {
            let crossing = (0..=N)
                .filter_map(|n| self.to_camera.eval(side(k, n as f64 / N as f64)))
                .filter(|c| {
                    let q = from_camera.apply(*c);
                    (0.0..=1.0).contains(&q[0]) && (0.0..=1.0).contains(&q[1]) && lit_by_another(*c)
                })
                .count();
            *s = crossing >= 2;
        }
        if !sides.iter().any(|s| *s) {
            sides = [true; 4];
        }
        sides
    }

    /// Its weight at camera point `c` (see `shares`): 0 outside its
    /// picture (half a pixel's grace), else the product, over its fading
    /// sides, of how far in from that side it is (as a share of its width
    /// or height), squared, plus a speck. Smooth everywhere inside (a
    /// polynomial: no ridge where two sides are equally near) and 0 on a
    /// fading side.
    pub fn weight(&self, c: [f64; 2]) -> f64 {
        let Some(p) = self.to_projector.eval(c) else {
            return 0.0;
        };
        let (w, h) = (self.pixels.0 as f64, self.pixels.1 as f64);
        if p[0] < -0.5 || p[1] < -0.5 || p[0] > w + 0.5 || p[1] > h + 0.5 {
            return 0.0;
        }
        let Some(sides) = self.edge else {
            return 1.0;
        };
        let away = [p[1] / h, 1.0 - p[1] / h, p[0] / w, 1.0 - p[0] / w];
        sides
            .iter()
            .zip(away)
            .filter(|(s, _)| **s)
            .map(|(_, a)| a.clamp(0.0, 1.0).powi(2))
            .product::<f64>()
            + SPECK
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
}

/// The result.
#[derive(Clone, Debug)]
pub struct Solved {
    pub canvas: Quad,
    pub projectors: Vec<ProjectorOut>,
    /// The inputs the camera didn't see (index, words; not in `words`).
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
    /// The brightness and colour match, when its flat fields were captured
    /// for every projector (Err: in words, why it can't be trusted).
    pub light: Option<Result<super::light::LightSolved, String>>,
}

impl Solved {
    /// No 2D result, with why in words: only projectors on the 3D stage
    /// were captured (they are placed there instead), or the 2D solve
    /// couldn't be done but they can still be placed.
    pub fn none(words: Vec<String>) -> Solved {
        Solved {
            canvas: [[0.0; 2]; 4],
            projectors: Vec::new(),
            unseen: Vec::new(),
            cover: Vec::new(),
            cover_size: (0, 0),
            picture: (1920, 1080),
            words,
            light: None,
        }
    }
}

/// The size of a cell of the coverage grid, in camera pixels.
pub const COVER_CELL: usize = 8;

/// Each projector's share at camera point `c` (indexed as `fits`).
pub fn shares(fits: &[&Fitted], c: [f64; 2]) -> Vec<f64> {
    let r: Vec<f64> = fits.iter().map(|f| f.weight(c)).collect();
    let sum: f64 = r.iter().sum();
    if sum > 0.0 {
        r.iter().map(|v| v / sum).collect()
    } else {
        r
    }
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
                // The way the first cell that turns at all turns; a cell that
                // turns the other way, none, or isn't a number is folded.
                if sign == 0.0 && s.is_finite() && s != 0.0 {
                    sign = s.signum();
                }
                if (s * sign).partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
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
        if d.camera != camera
            || d.samples.len() < s.min_samples
            || d.lit.is_empty()
            || d.seen < 0.0005
        {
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
    let fields: Vec<Sides> = (0..fitted.len())
        .map(|k| {
            let others: Vec<&Fitted> = fitted
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != k)
                .map(|(_, (_, f))| f)
                .collect();
            fitted[k].1.edges_in(&from_camera, &others)
        })
        .collect();
    for ((_, f), e) in fitted.iter_mut().zip(fields) {
        f.edge = Some(e);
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
    // Each display's blend map grid and its points' camera points (for the
    // brightness and colour match's gain maps).
    let mut grids: Vec<super::light::LightOut> = Vec::new();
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
        let mut values: Vec<Option<f64>> = Vec::with_capacity(map_cols * map_rows);
        let mut points: Vec<Option<[f64; 2]>> = Vec::with_capacity(map_cols * map_rows);
        let part_box = [x0, y0, x1 - x0, y1 - y0];
        for j in 0..map_rows {
            for i in 0..map_cols {
                let p = [
                    i as f64 / (map_cols - 1) as f64 * pw,
                    j as f64 / (map_rows - 1) as f64 * ph,
                ];
                // Where the canvas point this pixel draws is (through the
                // mesh it draws with, smoothed or not), else where its light
                // lands.
                let c = f.to_camera.eval(p).map(|c| {
                    drawn_from(
                        &mesh,
                        part_box,
                        [p[0] / pw, p[1] / ph],
                        from_camera.apply(c),
                    )
                    .map_or(c, |q| to_camera.apply(q))
                });
                // Past the canvas nothing is drawn, but the map is
                // interpolated across its edge: there it takes the share
                // at the nearest place of the canvas, so the shares inside
                // aren't pulled by edges outside it (another projector's
                // picture ending just past the canvas).
                let at = c.map(|c| {
                    let q = from_camera.apply(c);
                    to_camera.apply([q[0].clamp(0.0005, 0.9995), q[1].clamp(0.0005, 0.9995)])
                });
                values.push(at.map(|c| shares(&all, c)[k]));
                points.push(at);
            }
        }
        // A point with no reading (past its horizon) takes its neighbours'.
        let values = fill_grid(values, map_cols, map_rows);
        if let Some(cells) = narrowest_ramp(&values, map_cols, map_rows)
            && cells < NARROW_CELLS
        {
            words.push(format!(
                "{name}: its overlap is narrow in places (about {} of its pixels): the blend \
                 fades across it in big steps. Overlap the projectors more if the seam shows.",
                (cells as f64 * pw / (map_cols - 1) as f64).round()
            ));
        }
        let values: Vec<f32> = values.into_iter().map(|v| v as f32).collect();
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
        grids.push(super::light::LightOut {
            fitted: k,
            index: *index,
            cols: map_cols,
            rows: map_rows,
            points,
        });
        projectors.push(ProjectorOut {
            index: *index,
            name,
            part,
            mesh,
            blend,
            outline,
        });
    }
    if projectors.is_empty() {
        words.extend(unseen.iter().map(|(_, w)| w.clone()));
        return Err(words.join(" "));
    }
    // The brightness and colour match, when every fitted projector's flat
    // fields were read.
    let readings: Option<Vec<super::light::LightIn>> = fitted
        .iter()
        .map(|(i, _)| {
            inputs[*i]
                .decoded
                .light
                .as_ref()
                .map(|r| super::light::LightIn {
                    name: inputs[*i].name.clone(),
                    readings: r,
                })
        })
        .collect();
    let light = readings.map(|r| super::light::solve_light(&r, &all, &grids, &to_camera));
    Ok(Solved {
        canvas,
        projectors,
        unseen,
        cover,
        cover_size: (cols, rows),
        picture,
        words,
        light,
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

/// A ramp of a blend map across fewer cells than this is called narrow.
const NARROW_CELLS: usize = 4;

/// The canvas point a projector draws at display place `d` (fractions):
/// the part place `u` with `mesh.eval(u) = d`, by Newton's method from
/// `guess` (a canvas point), as a canvas point; None if it doesn't settle.
fn drawn_from(mesh: &Mesh, part: [f64; 4], d: [f64; 2], guess: [f64; 2]) -> Option<[f64; 2]> {
    let [x0, y0, w, h] = part;
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let mut u = [(guess[0] - x0) / w, (guess[1] - y0) / h];
    let at = |u: [f64; 2]| {
        let p = mesh.eval(u[0] as f32, u[1] as f32);
        [p[0] as f64, p[1] as f64]
    };
    const E: f64 = 1e-3;
    for _ in 0..12 {
        let p = at(u);
        let r = [p[0] - d[0], p[1] - d[1]];
        if r[0].abs() < 2e-5 && r[1].abs() < 2e-5 {
            return Some([x0 + u[0] * w, y0 + u[1] * h]);
        }
        let px = at([u[0] + E, u[1]]);
        let py = at([u[0], u[1] + E]);
        let (a, b) = ((px[0] - p[0]) / E, (py[0] - p[0]) / E);
        let (c, e) = ((px[1] - p[1]) / E, (py[1] - p[1]) / E);
        let det = a * e - b * c;
        if det.abs().partial_cmp(&1e-12) != Some(std::cmp::Ordering::Greater) {
            return None;
        }
        u[0] -= (e * r[0] - b * r[1]) / det;
        u[1] -= (a * r[1] - c * r[0]) / det;
        if !(u[0].is_finite() && u[1].is_finite()) {
            return None;
        }
    }
    None
}

/// Fill the grid's unknown points from their known neighbours (outward,
/// each the mean of those around it); all unknown is all 0.
fn fill_grid(values: Vec<Option<f64>>, cols: usize, rows: usize) -> Vec<f64> {
    let mut v = values;
    loop {
        let mut next = Vec::new();
        for j in 0..rows {
            for i in 0..cols {
                if v[j * cols + i].is_some() {
                    continue;
                }
                let mut sum = 0.0;
                let mut n = 0;
                for (di, dj) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                    let (a, b) = (i as i64 + di, j as i64 + dj);
                    if a >= 0
                        && b >= 0
                        && a < cols as i64
                        && b < rows as i64
                        && let Some(x) = v[b as usize * cols + a as usize]
                    {
                        sum += x;
                        n += 1;
                    }
                }
                if n > 0 {
                    next.push((j * cols + i, sum / n as f64));
                }
            }
        }
        if next.is_empty() {
            break;
        }
        for (k, x) in next {
            v[k] = Some(x);
        }
    }
    v.into_iter().map(|x| x.unwrap_or(0.0)).collect()
}

/// About how many cells a blend map's steepest ramp spans: one over its
/// largest step between neighbouring points along a row or a column (a
/// ramp from nothing to everything across n cells steps by about 1/n at
/// its steepest); None with no ramp.
fn narrowest_ramp(values: &[f64], cols: usize, rows: usize) -> Option<usize> {
    let mut step = 0.0f64;
    for j in 0..rows {
        for i in 0..cols {
            let v = values[j * cols + i];
            if i + 1 < cols {
                step = step.max((values[j * cols + i + 1] - v).abs());
            }
            if j + 1 < rows {
                step = step.max((values[(j + 1) * cols + i] - v).abs());
            }
        }
    }
    (step > 0.02).then(|| (1.0 / step).round() as usize)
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
    fn grid_points_with_no_reading_take_their_neighbours() {
        // A 3 × 3 grid with its middle and a corner unknown.
        let v = vec![
            None,
            Some(1.0),
            Some(1.0),
            Some(0.0),
            None,
            Some(1.0),
            Some(0.0),
            Some(0.0),
            Some(1.0),
        ];
        let f = fill_grid(v, 3, 3);
        assert_eq!(f[4], 0.5);
        assert_eq!(f[0], 0.5);
        assert!(fill_grid(vec![None; 4], 2, 2).iter().all(|v| *v == 0.0));
    }

    #[test]
    fn a_narrow_ramp_is_found_by_its_steepest_step() {
        let row = |ramp: &[f64]| {
            let mut v = vec![0.0; 3];
            v.extend_from_slice(ramp);
            v.extend(vec![1.0; 3]);
            v
        };
        let wide = row(&[0.1, 0.3, 0.5, 0.7, 0.9]);
        assert_eq!(narrowest_ramp(&wide, wide.len(), 1), Some(5));
        let narrow = row(&[0.5]);
        assert_eq!(narrowest_ramp(&narrow, narrow.len(), 1), Some(2));
        assert_eq!(narrowest_ramp(&[1.0; 8], 8, 1), None);
    }

    #[test]
    fn the_canvas_point_a_mesh_draws_at_a_place_is_found() {
        let mut mesh = Mesh::grid(5, 5);
        for p in &mut mesh.points {
            *p = [0.1 + 0.7 * p[0] + 0.05 * p[1], 0.2 + 0.6 * p[1]];
        }
        let part = [0.2, 0.1, 0.5, 0.8];
        let u = [0.3f32, 0.6f32];
        let d = mesh.eval(u[0], u[1]);
        let q = drawn_from(&mesh, part, [d[0] as f64, d[1] as f64], [0.5, 0.5]).unwrap();
        let want = [0.2 + 0.3 * 0.5, 0.1 + 0.6 * 0.8];
        assert!(
            (q[0] - want[0]).abs() < 1e-3 && (q[1] - want[1]).abs() < 1e-3,
            "{q:?}"
        );
    }

    #[test]
    fn a_folded_mesh_is_found_and_an_even_one_is_not() {
        let mut m = Mesh::grid(5, 5);
        assert_eq!(folds(&m, 16.0 / 9.0), 0);
        *m.point_mut(2, 2) = [0.9, 0.5];
        assert!(folds(&m, 16.0 / 9.0) > 0);
    }
}
