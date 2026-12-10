//! Drawing a text cue: the words laid out, wrapped and rasterized into an
//! RGBA picture the size of the output, which then plays like any image.
//!
//! The font is the cue's (`fonts::faces_for`: a family on this computer or
//! in the cue's font file), else NewQ's own; each character takes the style
//! of the spans over it (`show::text_style`): bold, italic, colour and size.
//! Round the words there may be an outline, a shadow and a box. A show from
//! before fonts and rich text draws exactly as it did (`legacy`, tested).
//! The picture is drawn when the text or its style changes, never per frame
//! (`engine::drawing_key`, `live_key`).

use crate::fonts::{self, Faces};
use crate::media::video::RgbaImage;
use crate::show::text_style::{self as ts};
use crate::show::{TextAlign, TextCue, TextVAlign};
use ab_glyph::{Font, PxScale, ScaleFont, point};
use std::path::Path;

/// Gap kept between text and the edge of the output when it sits at the top or bottom.
const MARGIN: f32 = 0.04;
/// Line spacing as a multiple of the font's own line height.
const LINE_SPACING: f32 = 1.05;
const SHADOW_ALPHA: f32 = 0.75;
/// How far letters lean when an upright face is made italic (across per down).
const SLANT: f32 = 0.2;
/// No letter is drawn taller than this many times the picture: its glyph box
/// alone is allocated whole as it is drawn (a span at 10x on a 4K display
/// would be gigabytes), and a bigger one is off the picture anyway.
const MOST_GLYPH: f32 = 2.0;
/// Nor taller than this many pixels, whatever the picture (an 8K one too).
const MOST_GLYPH_PX: f32 = 4096.0;

/// The size of a look's letters as a multiple of the cue's (`px`, in pixels):
/// a span's `scale`, no larger than `MOST_GLYPH` times the picture's
/// `height` nor `MOST_GLYPH_PX`. The cue's own size (1) is never made
/// smaller (it is at most the picture's height). Layout and
/// drawing both read the look's scale, so both use this.
fn capped_scale(px: f32, scale: f32, height: u32) -> f32 {
    let most = (MOST_GLYPH * height as f32).min(MOST_GLYPH_PX) / px.max(1.0);
    scale.min(most.max(1.0))
}

/// How one character is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    /// Its face, in `Faces::fonts` (a character the face lacks is drawn by
    /// one of the bundled fonts after it).
    face: usize,
    fake_bold: bool,
    fake_italic: bool,
    color: [u8; 4],
    /// A multiple of the cue's size.
    scale: f32,
}

struct Glyph {
    font: usize,
    ch: char,
    look: usize,
    /// Distance from the start of the line.
    x: f32,
}

struct Line {
    glyphs: Vec<Glyph>,
    width: f32,
    /// The largest of its characters' sizes (1 for an empty line), which its
    /// height follows.
    scale: f32,
}

impl Line {
    fn new() -> Line {
        Line {
            glyphs: Vec::new(),
            width: 0.0,
            scale: 1.0,
        }
    }
}

/// Which font draws `ch` in the face `face`: the face if it has it, else the
/// first bundled font that does, else the face.
fn font_for(faces: &Faces, face: usize, ch: char) -> usize {
    if faces.fonts[face].glyph_id(ch).0 != 0 {
        return face;
    }
    faces.fonts[faces.bundled_from..]
        .iter()
        .position(|f| f.glyph_id(ch).0 != 0)
        .map_or(face, |p| p + faces.bundled_from)
}

/// What the layout works from.
struct Setting<'a> {
    faces: &'a Faces,
    looks: &'a [Look],
    /// The cue's size in pixels.
    px: f32,
    /// Added after each letter, in pixels at the cue's size.
    spacing: f32,
}

impl Setting<'_> {
    fn scale(&self, look: usize) -> PxScale {
        PxScale::from(self.px * self.looks[look].scale)
    }

    /// The font that draws `ch` in `look` and how far it moves the pen on.
    fn advance(&self, ch: char, look: usize, prev: Option<(usize, char, usize)>) -> (usize, f32) {
        let l = &self.looks[look];
        let fi = font_for(self.faces, l.face, ch);
        let sf = self.faces.fonts[fi].as_scaled(self.scale(look));
        let mut a = sf.h_advance(sf.glyph_id(ch));
        if let Some((pf, pc, pl)) = prev
            && pf == fi
            && self.looks[pl].scale == l.scale
        {
            a += sf.kern(sf.glyph_id(pc), sf.glyph_id(ch));
        }
        (fi, a + self.spacing * l.scale)
    }

    /// The letter spacing after a character of `look`.
    fn after(&self, look: usize) -> f32 {
        self.spacing * self.looks[look].scale
    }
}

/// A word's characters (each with its look) and the space after it, if any.
type Word<'a> = (&'a [(char, usize)], Option<(char, usize)>);

/// Lay out `text` (each character with its look) in lines no wider than
/// `max_width` pixels. Words longer than a line are broken where they overflow.
fn layout(set: &Setting, text: &[(char, usize)], max_width: f32) -> Vec<Line> {
    let mut lines = Vec::new();
    let flush = |line: &mut Line, lines: &mut Vec<Line>| {
        // Trailing spaces would push a centred line off-centre.
        while line.glyphs.last().is_some_and(|g| g.ch == ' ') {
            let g = line.glyphs.pop().expect("checked");
            let (_, a) = set.advance(g.ch, g.look, None);
            line.width -= a;
        }
        // (No room after the last letter either.)
        if let Some(g) = line.glyphs.last() {
            line.width -= set.after(g.look);
        }
        line.scale = line
            .glyphs
            .iter()
            .map(|g| set.looks[g.look].scale)
            .reduce(f32::max)
            .unwrap_or(1.0);
        lines.push(std::mem::replace(line, Line::new()));
    };
    for paragraph in text.split(|(c, _)| *c == '\n') {
        let mut line = Line::new();
        let mut prev: Option<(usize, char, usize)> = None;
        // The words, each with the space after it (as `split(' ')`).
        let mut words: Vec<Word> = Vec::new();
        let mut start = 0;
        for (i, e) in paragraph.iter().enumerate() {
            if e.0 == ' ' {
                words.push((&paragraph[start..i], Some(*e)));
                start = i + 1;
            }
        }
        words.push((&paragraph[start..], None));
        for (word, sep) in words {
            let token: Vec<(char, usize)> = word.iter().copied().chain(sep).collect();
            // Width of the word on its own, to decide whether it fits here.
            let mut w = 0.0;
            let mut p = None;
            for &(ch, look) in &token {
                let (fi, a) = set.advance(ch, look, p);
                w += a;
                p = Some((fi, ch, look));
            }
            let word_w = w - sep.map_or(0.0, |(c, l)| set.advance(c, l, None).1);
            if !line.glyphs.is_empty() && line.width + word_w > max_width {
                flush(&mut line, &mut lines);
                prev = None;
            }
            for &(ch, look) in &token {
                let (fi, a) = set.advance(ch, look, prev);
                // A word wider than a whole line breaks wherever it runs out.
                if line.width + a > max_width && !line.glyphs.is_empty() && ch != ' ' {
                    flush(&mut line, &mut lines);
                }
                line.glyphs.push(Glyph {
                    font: fi,
                    ch,
                    look,
                    x: line.width,
                });
                line.width += a;
                prev = Some((fi, ch, look));
            }
        }
        flush(&mut line, &mut lines);
    }
    lines
}

/// Blend a colour of coverage `a` over a straight-alpha RGBA pixel.
fn blend(dst: &mut [u8], rgb: [u8; 3], a: f32) {
    let a = a.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let da = f32::from(dst[3]) / 255.0;
    let out = a + da * (1.0 - a);
    for i in 0..3 {
        let c = (f32::from(rgb[i]) * a + f32::from(dst[i]) * da * (1.0 - a)) / out;
        dst[i] = c.round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// Rasterize one glyph with its origin at `at`, telling `put` each pixel's
/// coverage (pixels off the picture left out).
fn raster(
    set: &Setting,
    g: &Glyph,
    at: (f32, f32),
    (w, h): (i32, i32),
    mut put: impl FnMut(usize, f32),
) {
    let look = &set.looks[g.look];
    let font = &set.faces.fonts[g.font];
    let glyph = font
        .glyph_id(g.ch)
        .with_scale_and_position(set.scale(g.look), point(at.0 + g.x, at.1));
    let Some(outlined) = font.outline_glyph(glyph) else {
        return;
    };
    let bounds = outlined.px_bounds();
    let slant = look.fake_italic;
    // Off the picture (a slant moves it sideways by up to its lean): not
    // drawn, so no glyph box is made for it.
    let lean_most = if slant {
        (at.1 - bounds.min.y).abs().max((at.1 - bounds.max.y).abs()) * SLANT + 1.0
    } else {
        0.0
    };
    if bounds.max.x + lean_most < 0.0
        || bounds.min.x - lean_most >= w as f32
        || bounds.max.y < 0.0
        || bounds.min.y >= h as f32
    {
        return;
    }
    outlined.draw(|gx, gy, c| {
        let py = bounds.min.y as i32 + gy as i32;
        let lean = if slant {
            ((at.1 - py as f32) * SLANT).round() as i32
        } else {
            0
        };
        let px = bounds.min.x as i32 + gx as i32 + lean;
        if px < 0 || py < 0 || px >= w || py >= h {
            return;
        }
        put((py * w + px) as usize, c);
    });
}

/// The nudges a faux bold draws a look's letters at (just the one without).
fn nudges(set: &Setting, look: usize) -> &'static [(f32, f32)] {
    if set.looks[look].fake_bold {
        &[(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
    } else {
        &[(0.0, 0.0)]
    }
}

/// How far a faux bold nudges a look's letters, in pixels.
fn nudge(set: &Setting, look: usize) -> f32 {
    (set.px * set.looks[look].scale * 0.03).max(0.7)
}

/// Draw the lines' glyphs at `places` (each line's start and baseline),
/// moved by `offset`, in `color` (None: each in its own) at `alpha` times its
/// own opacity. A faux bold's nudges are drawn in turn over all the glyphs,
/// as it always was.
fn draw_lines(
    img: &mut RgbaImage,
    set: &Setting,
    lines: &[Line],
    places: &[(f32, f32)],
    offset: f32,
    color: Option<[u8; 3]>,
    alpha: f32,
) {
    let size = (img.width as i32, img.height as i32);
    for (line, &(x, y)) in lines.iter().zip(places) {
        for k in 0..4 {
            for g in &line.glyphs {
                let Some(&(nx, ny)) = nudges(set, g.look).get(k) else {
                    continue;
                };
                let e = nudge(set, g.look);
                let look = &set.looks[g.look];
                let rgb = color.unwrap_or([look.color[0], look.color[1], look.color[2]]);
                let a = alpha * (f32::from(look.color[3]) / 255.0);
                let at = (x + offset + nx * e, y + offset + ny * e);
                let data = &mut img.data;
                raster(set, g, at, size, |i, c| {
                    blend(&mut data[i * 4..i * 4 + 4], rgb, c * a);
                });
            }
        }
    }
}

/// The letters' coverage (each pixel's most), for an outline.
fn coverage(set: &Setting, lines: &[Line], places: &[(f32, f32)], size: (u32, u32)) -> Vec<f32> {
    let mut cov = vec![0.0f32; (size.0 * size.1) as usize];
    let wh = (size.0 as i32, size.1 as i32);
    for (line, &(x, y)) in lines.iter().zip(places) {
        for g in &line.glyphs {
            let e = nudge(set, g.look);
            for &(nx, ny) in nudges(set, g.look) {
                raster(set, g, (x + nx * e, y + ny * e), wh, |i, c| {
                    cov[i] = cov[i].max(c.min(1.0));
                });
            }
        }
    }
    cov
}

/// The squared distance transform of one row or column (Felzenszwalb and
/// Huttenlocher): `f` in, each place's least `f[q] + (p - q)²` out.
fn edt_1d(f: &[f32], out: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        if f[q] == f32::INFINITY {
            continue;
        }
        loop {
            let p = v[k];
            if f[p] == f32::INFINITY {
                // (Only the first can be empty: start again from here.)
                v[k] = q;
                z[k] = f32::NEG_INFINITY;
                z[k + 1] = f32::INFINITY;
                break;
            }
            let s = ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q - p) as f32);
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if s <= z[k] {
                v[k] = q;
                z[k + 1] = f32::INFINITY;
                break;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f32::INFINITY;
            break;
        }
    }
    if f[v[0]] == f32::INFINITY {
        out.fill(f32::INFINITY);
        return;
    }
    k = 0;
    for (q, o) in out.iter_mut().enumerate() {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let p = v[k];
        let d = q as f32 - p as f32;
        *o = d * d + f[p];
    }
}

/// An outline `r` pixels wide round the coverage `cov` of a `w`×`h` picture:
/// each pixel's opacity, smoothed at its edge. Worked out only over the box
/// the letters are in.
fn outline_mask(cov: &[f32], (w, h): (u32, u32), r: f32) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0.0f32; w * h];
    // The letters' box, with room for the outline.
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (i, c) in cov.iter().enumerate() {
        if *c > 0.0 {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    if x0 == usize::MAX {
        return out;
    }
    let pad = r.ceil() as usize + 2;
    let (x0, y0) = (x0.saturating_sub(pad), y0.saturating_sub(pad));
    let (x1, y1) = ((x1 + pad).min(w - 1), (y1 + pad).min(h - 1));
    let (rw, rh) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut d = vec![f32::INFINITY; rw * rh];
    for y in 0..rh {
        for x in 0..rw {
            if cov[(y0 + y) * w + x0 + x] >= 0.5 {
                d[y * rw + x] = 0.0;
            }
        }
    }
    let n = rw.max(rh);
    let (mut f, mut o, mut v, mut z) = (
        vec![0.0f32; n],
        vec![0.0f32; n],
        vec![0usize; n],
        vec![0.0f32; n + 1],
    );
    for x in 0..rw {
        for y in 0..rh {
            f[y] = d[y * rw + x];
        }
        edt_1d(&f[..rh], &mut o[..rh], &mut v, &mut z);
        for y in 0..rh {
            d[y * rw + x] = o[y];
        }
    }
    for y in 0..rh {
        f[..rw].copy_from_slice(&d[y * rw..(y + 1) * rw]);
        edt_1d(&f[..rw], &mut o[..rw], &mut v, &mut z);
        d[y * rw..(y + 1) * rw].copy_from_slice(&o[..rw]);
    }
    for y in 0..rh {
        for x in 0..rw {
            let i = (y0 + y) * w + x0 + x;
            let edge = (r + 1.0 - d[y * rw + x].sqrt()).clamp(0.0, 1.0);
            out[i] = edge.max(cov[i]);
        }
    }
    out
}

/// Blend `rgb` at `alpha` times `mask` (moved by `offset` pixels) over the picture.
fn paint_mask(img: &mut RgbaImage, mask: &[f32], offset: i32, rgb: [u8; 3], alpha: f32) {
    let (w, h) = (img.width as i32, img.height as i32);
    for (i, m) in mask.iter().enumerate() {
        if *m <= 0.0 {
            continue;
        }
        let (x, y) = (i as i32 % w + offset, i as i32 / w + offset);
        if x < 0 || y < 0 || x >= w || y >= h {
            continue;
        }
        let j = ((y * w + x) * 4) as usize;
        blend(&mut img.data[j..j + 4], rgb, m * alpha);
    }
}

/// Draw a text cue on a transparent picture of `size` (the output's size),
/// in NewQ's own font or a font installed here.
pub fn render(cue: &TextCue, size: (u32, u32)) -> RgbaImage {
    render_with(cue, size, None)
}

/// `render`, with the cue's font file as this computer has it (reached
/// through `net::media::local_path`; None: it has none, or it isn't here yet).
pub fn render_with(cue: &TextCue, size: (u32, u32), font_file: Option<&Path>) -> RgbaImage {
    let (w, h) = (size.0.max(2), size.1.max(2));
    let mut img = RgbaImage {
        width: w,
        height: h,
        data: vec![0; (w * h * 4) as usize],
        depth: Default::default(),
    };
    if cue.text.trim().is_empty() {
        return img;
    }
    // Each character's look: the cue's, changed by the spans over it.
    let chars: Vec<char> = cue.text.chars().collect();
    let per = ts::per_char(&cue.spans, chars.len());
    // The styles the letters are in: only their faces are read.
    let mut used = [false; 4];
    for s in &per {
        used[Faces::index(s.bold.unwrap_or(cue.bold), s.italic.unwrap_or(cue.italic))] = true;
    }
    let faces = if cue.font.is_default() && font_file.is_none() {
        Faces::own()
    } else {
        fonts::faces_for(&cue.font, font_file, used)
    };
    if let Some(why) = &faces.fell_back {
        log::debug!("text: drawn in NewQ's own font: {why}");
    }
    if faces.fonts.is_empty() {
        return img;
    }
    let px = (cue.size.clamp(0.005, 1.0) * h as f32).max(4.0);
    let mut looks: Vec<Look> = Vec::new();
    let text: Vec<(char, usize)> = chars
        .iter()
        .zip(&per)
        .map(|(&ch, s)| {
            let (face, fake_bold, fake_italic) =
                faces.face(s.bold.unwrap_or(cue.bold), s.italic.unwrap_or(cue.italic));
            let look = Look {
                face,
                fake_bold,
                fake_italic,
                color: s.color.unwrap_or(cue.color),
                scale: capped_scale(px, ts::span_scale(s.size), h),
            };
            let i = looks.iter().position(|l| *l == look).unwrap_or_else(|| {
                looks.push(look);
                looks.len() - 1
            });
            (ch, i)
        })
        .collect();

    let set = Setting {
        faces: &faces,
        looks: &looks,
        px,
        spacing: px
            * ts::sane(
                cue.letter_spacing,
                0.0,
                ts::LETTER_SPACING.0,
                ts::LETTER_SPACING.1,
            ),
    };
    let region_w = (cue.width.clamp(0.05, 1.0) * w as f32).max(px);
    let lines = layout(&set, &text, region_w);

    // Line heights follow the cue's regular face.
    let metrics = faces.face(false, false).0;
    let sf = faces.fonts[metrics].as_scaled(PxScale::from(px));
    let line_spacing = ts::sane(
        cue.line_spacing,
        1.0,
        ts::LINE_SPACING.0,
        ts::LINE_SPACING.1,
    );
    let line_h = (sf.ascent() - sf.descent() + sf.line_gap()) * LINE_SPACING * line_spacing;
    let block_h = line_h * lines.iter().map(|l| l.scale).sum::<f32>();
    let margin = MARGIN * h as f32;
    let top = match cue.valign {
        TextVAlign::Top => margin,
        TextVAlign::Middle => (h as f32 - block_h) / 2.0,
        TextVAlign::Bottom => h as f32 - margin - block_h,
    };
    let left = (w as f32 - region_w) / 2.0;
    // Each line's start and baseline.
    let mut down = 0.0f32;
    let places: Vec<(f32, f32)> = lines
        .iter()
        .map(|line| {
            let x = match cue.align {
                TextAlign::Left => left,
                TextAlign::Center => left + (region_w - line.width) / 2.0,
                TextAlign::Right => left + region_w - line.width,
            };
            let y = top + line_h * down + sf.ascent() * line.scale;
            down += line.scale;
            (x, y)
        })
        .collect();

    let outline = cue
        .outline
        .map(|o| (o, ts::sane(o.width, 0.0, 0.0, ts::OUTLINE_MOST) * px))
        .filter(|(_, r)| *r >= 0.25);
    if let Some(b) = &cue.background {
        let pad =
            ts::sane(b.padding, 0.3, 0.0, ts::PADDING_MOST) * px + outline.map_or(0.0, |(_, r)| r);
        let inked = lines
            .iter()
            .zip(&places)
            .filter(|(l, _)| !l.glyphs.is_empty());
        let x0 = inked.clone().map(|(_, p)| p.0).reduce(f32::min);
        let x1 = inked.map(|(l, p)| p.0 + l.width).reduce(f32::max);
        if let (Some(x0), Some(x1)) = (x0, x1) {
            let clip = |v: f32, most: u32| v.round().max(0.0).min(most as f32) as u32;
            let (bx0, bx1) = (clip(x0 - pad, w), clip(x1 + pad, w));
            // From the first line's top to the last one's descender (not
            // its gap under), so the words sit in the middle of it.
            let bottom = lines
                .last()
                .zip(places.last())
                .map_or(top + block_h, |(l, p)| p.1 - sf.descent() * l.scale);
            let (by0, by1) = (clip(top - pad, h), clip(bottom + pad, h));
            let rgb = [b.color[0], b.color[1], b.color[2]];
            let a = f32::from(b.color[3]) / 255.0;
            for y in by0..by1 {
                for x in bx0..bx1 {
                    let i = ((y * w + x) * 4) as usize;
                    blend(&mut img.data[i..i + 4], rgb, a);
                }
            }
        }
    }
    let alpha = f32::from(cue.color[3]) / 255.0;
    let shadow = (px * 0.05).max(1.0);
    match outline {
        None => {
            if cue.shadow {
                draw_lines(
                    &mut img,
                    &set,
                    &lines,
                    &places,
                    shadow,
                    Some([0, 0, 0]),
                    SHADOW_ALPHA,
                );
            }
        }
        Some((o, r)) => {
            let mask = outline_mask(&coverage(&set, &lines, &places, (w, h)), (w, h), r);
            if cue.shadow {
                paint_mask(
                    &mut img,
                    &mask,
                    shadow.round() as i32,
                    [0, 0, 0],
                    SHADOW_ALPHA * alpha,
                );
            }
            let a = f32::from(o.color[3]) / 255.0;
            paint_mask(&mut img, &mask, 0, [o.color[0], o.color[1], o.color[2]], a);
        }
    }
    draw_lines(&mut img, &set, &lines, &places, 0.0, None, 1.0);
    img
}

#[cfg(test)]
mod legacy;

#[cfg(test)]
#[path = "text/tests.rs"]
mod tests;
