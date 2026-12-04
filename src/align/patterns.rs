//! What a projector throws while it is aligned: white, black, then Gray-code
//! stripes for its columns and its rows, most significant first, each
//! followed by its inverse (a pixel's bit is whichever of the two the camera
//! saw brighter, so no threshold has to be guessed). For the brightness and
//! colour match (`light.rs`), then flat fields: red, green, blue and a mid
//! grey, and white again (`light_sequence`).

/// Which way the stripes code: columns (x) or rows (y).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    Columns,
    Rows,
}

/// One picture of the sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pattern {
    White,
    Black,
    /// Bit `bit` (0 the coarsest) of the Gray code of each pixel's column
    /// or row: lit where it is 1 (or 0, for the inverse).
    Stripes {
        axis: Axis,
        bit: u8,
        inverse: bool,
    },
    /// The whole picture one colour (a flat field, for the brightness and
    /// colour match): red, green, blue or a grey, as 8-bit signals.
    Flat([u8; 3]),
    /// White again, last: whether the camera's exposure moved meanwhile.
    Again,
}

/// How many bits code `0..n`.
pub fn bits(n: u32) -> u8 {
    let mut b = 0u8;
    while (1u64 << b) < n as u64 {
        b += 1;
    }
    b.max(1)
}

/// The Gray code of `v`.
pub fn gray(v: u32) -> u32 {
    v ^ (v >> 1)
}

/// The number whose Gray code is `g`.
pub fn from_gray(mut g: u32) -> u32 {
    let mut v = g;
    while g > 0 {
        g >>= 1;
        v ^= g;
    }
    v
}

/// The flat fields of the brightness and colour match, in order: full red,
/// green and blue (each projector's primaries), a mid grey (its gamma), then
/// white again (`Pattern::Again`: the camera's exposure is checked against
/// the first white). The camera's own response comes from the stripes
/// (`light::response`), so no grey levels are needed for it.
pub fn light_sequence() -> Vec<Pattern> {
    vec![
        Pattern::Flat([255, 0, 0]),
        Pattern::Flat([0, 255, 0]),
        Pattern::Flat([0, 0, 255]),
        Pattern::Flat(MID_GREY),
        Pattern::Again,
    ]
}

/// The mid grey's signal (half of 255, rounded up).
pub const MID_GREY: [u8; 3] = [128, 128, 128];

/// The whole sequence for a projector of `size` pixels: black, white, the
/// columns' bits and the rows', each bit then its inverse.
pub fn sequence(size: (u32, u32)) -> Vec<Pattern> {
    let mut out = vec![Pattern::Black, Pattern::White];
    for (axis, n) in [(Axis::Columns, size.0), (Axis::Rows, size.1)] {
        for bit in 0..bits(n) {
            for inverse in [false, true] {
                out.push(Pattern::Stripes { axis, bit, inverse });
            }
        }
    }
    out
}

impl Pattern {
    /// Whether pixel (`x`, `y`) of a projector of `size` is lit.
    pub fn lit(&self, x: u32, y: u32, size: (u32, u32)) -> bool {
        match *self {
            Pattern::White | Pattern::Again => true,
            Pattern::Flat(rgb) => rgb != [0, 0, 0],
            Pattern::Black => false,
            Pattern::Stripes { axis, bit, inverse } => {
                let (v, n) = match axis {
                    Axis::Columns => (x, size.0),
                    Axis::Rows => (y, size.1),
                };
                let b = bits(n);
                let on = bit < b && (gray(v) >> (b - 1 - bit)) & 1 == 1;
                on != inverse
            }
        }
    }

    /// Its picture at `size`, RGBA, row by row (white is 255, black 0).
    #[cfg(test)]
    pub fn rgba(&self, size: (u32, u32)) -> Vec<u8> {
        let (w, h) = (size.0 as usize, size.1 as usize);
        let px = |on: bool| {
            if on {
                [255u8, 255, 255, 255]
            } else {
                [0, 0, 0, 255]
            }
        };
        let mut out = Vec::with_capacity(w * h * 4);
        match self {
            Pattern::Stripes {
                axis: Axis::Rows, ..
            } => {
                for y in 0..h {
                    let p = px(self.lit(0, y as u32, size));
                    for _ in 0..w {
                        out.extend_from_slice(&p);
                    }
                }
            }
            _ => {
                let row: Vec<u8> = (0..w)
                    .flat_map(|x| px(self.lit(x as u32, 0, size)))
                    .collect();
                for _ in 0..h {
                    out.extend_from_slice(&row);
                }
            }
        }
        out
    }

    /// Its picture at `size` as the smallest strip that stretched over the
    /// whole of it is the same picture: `size.0 × 1` for columns, `1 ×
    /// size.1` for rows, a pixel for white and black. RGBA, with its width
    /// and height.
    pub fn strip(&self, size: (u32, u32)) -> (u32, u32, Vec<u8>) {
        let px = |on: bool| {
            if on {
                [255u8, 255, 255, 255]
            } else {
                [0, 0, 0, 255]
            }
        };
        match *self {
            Pattern::White | Pattern::Black | Pattern::Again => {
                (1, 1, px(self.lit(0, 0, size)).to_vec())
            }
            Pattern::Flat([r, g, b]) => (1, 1, vec![r, g, b, 255]),
            Pattern::Stripes {
                axis: Axis::Columns,
                ..
            } => (
                size.0,
                1,
                (0..size.0).flat_map(|x| px(self.lit(x, 0, size))).collect(),
            ),
            Pattern::Stripes {
                axis: Axis::Rows, ..
            } => (
                1,
                size.1,
                (0..size.1).flat_map(|y| px(self.lit(0, y, size))).collect(),
            ),
        }
    }

    /// What it is, in words, for the progress line.
    pub fn words(&self, size: (u32, u32)) -> String {
        match *self {
            Pattern::White => "white".into(),
            Pattern::Black => "black".into(),
            Pattern::Again => "white again (is the camera's exposure steady?)".into(),
            Pattern::Flat([r, g, b]) => match (r, g, b) {
                (_, 0, 0) => "red, for its colour".into(),
                (0, _, 0) => "green, for its colour".into(),
                (0, 0, _) => "blue, for its colour".into(),
                _ => "grey, for its gamma".into(),
            },
            Pattern::Stripes { axis, bit, inverse } => {
                let (name, n) = match axis {
                    Axis::Columns => ("columns", size.0),
                    Axis::Rows => ("rows", size.1),
                };
                format!(
                    "{name}, stripes {} of {}{}",
                    bit + 1,
                    bits(n),
                    if inverse { ", inverted" } else { "" }
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_codes_go_both_ways_and_change_one_bit_at_a_time() {
        for v in 0..5000u32 {
            assert_eq!(from_gray(gray(v)), v);
            assert_eq!((gray(v) ^ gray(v + 1)).count_ones(), 1);
        }
        assert_eq!(bits(1280), 11);
        assert_eq!(bits(720), 10);
        assert_eq!(bits(1024), 10);
        assert_eq!(bits(1), 1);
    }

    #[test]
    fn the_sequence_is_black_white_then_each_bit_and_its_inverse() {
        let s = sequence((1280, 720));
        assert_eq!(s.len(), 2 + 2 * 11 + 2 * 10);
        assert_eq!(s[0], Pattern::Black);
        assert_eq!(s[1], Pattern::White);
        // Every stripe picture's inverse lights exactly the other pixels.
        for pair in s[2..].chunks(2) {
            for (x, y) in [(0, 0), (17, 300), (1279, 719), (640, 360)] {
                assert_ne!(
                    pair[0].lit(x, y, (1280, 720)),
                    pair[1].lit(x, y, (1280, 720))
                );
            }
        }
        // The pixels' bits read back as their columns.
        let cols: Vec<Pattern> = s[2..]
            .iter()
            .copied()
            .filter(|p| {
                matches!(
                    p,
                    Pattern::Stripes {
                        axis: Axis::Columns,
                        inverse: false,
                        ..
                    }
                )
            })
            .collect();
        for x in [0u32, 1, 2, 511, 512, 1000, 1279] {
            let g = cols
                .iter()
                .fold(0u32, |g, p| (g << 1) | p.lit(x, 0, (1280, 720)) as u32);
            assert_eq!(from_gray(g), x);
        }
        let pic = s[2].rgba((8, 2));
        assert_eq!(pic.len(), 8 * 2 * 4);
        // A strip stretched over the picture is the picture.
        for p in &s {
            let size = (40u32, 24u32);
            let (w, h, strip) = p.strip(size);
            let full = p.rgba(size);
            for y in 0..size.1 {
                for x in 0..size.0 {
                    let (sx, sy) = (x * w / size.0, y * h / size.1);
                    let a = ((sy * w + sx) * 4) as usize;
                    let b = ((y * size.0 + x) * 4) as usize;
                    assert_eq!(strip[a..a + 4], full[b..b + 4], "{p:?} at {x},{y}");
                }
            }
        }
    }
}
