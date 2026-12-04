//! A NotchLC writer for tests only: FFmpeg reads NotchLC but can't write it,
//! and no file from Notch is in the repository, so the tests make their own.
//!
//! Written from the format as FFmpeg's decoder (`libavcodec/notchlc.c`)
//! reads it, not from Notch's encoder: a frame is `NLC1`, its sizes and a
//! packing (0 LZF, 1 LZ4, 2 stored), then a header of ten little-endian
//! words (the picture's size and where each part starts), then
//! - luma: a 4 × 4 block is a 32-bit word (12-bit low and high, and a width
//!   of 1 to 4 bits for each of its rows), its 16 samples are that many bits
//!   each, between low and high, in a bit stream of their own for each row
//!   of blocks;
//! - chroma: a 16 × 16 block holds two 8-bit end points for U and V and a
//!   2-bit choice between them for each 4 × 4 (or finer: 8 × 8 and escape
//!   forms, not written here);
//! - alpha: a 16 × 16 block holds a 2-bit mode for each 4 × 4 (transparent,
//!   opaque, or between two 8-bit end points), or the frame says it has none.
//!
//! Kept simple: luma within 3 codes of each other across a 4 × 4 block is
//! written exactly (2 bits a sample: `low + k`, k = 0..3), wider blocks with
//! 4 bits a sample (nearest of 16 levels); chroma one colour a 16 × 16
//! block; alpha 0, 255 or one other value a 16 × 16 block; LZ4 as one run
//! of literals (no matches), or stored.
//!
//! **What FFmpeg's reading changed** (both are what this writer is made to
//! be read alike by): FFmpeg up to at least 9.0.2 (the builds NewQ ships)
//! widens an 8-bit chroma or alpha value `c` to 12 bits as `c << 4 | (c &
//! 15)` and reads one alpha record a 16 × 16 block; FFmpeg's later sources
//! widen as `c << 4 | c >> 4` and read one record for each between-valued
//! 4 × 4. So chroma bytes here have both nibbles alike (0x44, 0x88: the same
//! 12 bits both ways), a 16 × 16 block has one between value, and its
//! record is written once for each 4 × 4 (the older reading takes the
//! first), both its end points the value. Alpha between 0 and 255 written
//! so differs by up to 15 twelve-bit codes between the two readings
//! (`alpha_range`). A real file's between-valued alpha (two end points and
//! a choice between them) is read quite differently by the two (the older
//! has no division by 7 and extrapolates): see "NotchLC" in
//! `.claude/notes/areas/media-and-streams.md`.

use std::path::Path;

/// How a frame's payload is packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packing {
    /// LZ4 (format 1); here a single run of literals.
    Lz4,
    /// Stored as it is (format 2).
    Stored,
}

/// A picture to write: its sizes are whole 16 × 16 blocks.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// 12-bit luma, row after row.
    pub luma: Vec<u16>,
    /// U and V bytes for each 16 × 16 block, row after row. Both nibbles of
    /// each alike (see the module's note).
    pub chroma: Vec<(u8, u8)>,
    /// Alpha for each 4 × 4 block, row after row: 0, 255, or one other value
    /// within a 16 × 16 block. None: opaque (the frame says it has none).
    pub alpha: Option<Vec<u8>>,
}

impl Picture {
    /// A picture of `luma(x, y)`, `chroma(bx, by)` a 16 × 16 block and
    /// `alpha(bx, by)` a 4 × 4 block (None: opaque).
    pub fn new(
        (width, height): (u32, u32),
        luma: impl Fn(u32, u32) -> u16,
        chroma: impl Fn(u32, u32) -> (u8, u8),
        alpha: Option<&dyn Fn(u32, u32) -> u8>,
    ) -> Picture {
        assert!(
            width.is_multiple_of(16) && height.is_multiple_of(16) && width > 0 && height > 0,
            "a NotchLC test picture is whole 16 × 16 blocks: {width}x{height}"
        );
        let luma = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| luma(x, y).min(4095))
            .collect();
        let chroma = (0..height / 16)
            .flat_map(|by| (0..width / 16).map(move |bx| (bx, by)))
            .map(|(bx, by)| chroma(bx, by))
            .collect();
        let alpha = alpha.map(|a| {
            (0..height / 4)
                .flat_map(|by| (0..width / 4).map(move |bx| (bx, by)))
                .map(|(bx, by)| a(bx, by))
                .collect()
        });
        Picture {
            width,
            height,
            luma,
            chroma,
            alpha,
        }
    }

    /// The 12-bit luma FFmpeg gives back at (x, y): what was written, when
    /// its 4 × 4 block spans no more than 3 codes.
    pub fn luma_at(&self, x: u32, y: u32) -> u16 {
        self.luma[(y * self.width + x) as usize]
    }

    /// The 12-bit luma FFmpeg gives back at (x, y), whatever its block:
    /// `luma_at` where the 4 × 4 block spans 3 codes or fewer, else the
    /// nearest of the 16 levels its block was written with (`luma_block`).
    pub fn luma_read(&self, x: u32, y: u32) -> u16 {
        let (bx, by) = (x / 4 * 4, y / 4 * 4);
        let block: Vec<u16> = (0..16)
            .map(|i| self.luma_at(bx + i % 4, by + i / 4))
            .collect();
        let lo = *block.iter().min().unwrap();
        let hi = *block.iter().max().unwrap();
        let v = self.luma_at(x, y);
        if hi - lo <= 3 {
            return v;
        }
        (0..16u32)
            .map(|k| lo + (u32::from(hi - lo) * k).div_ceil(15) as u16)
            .min_by_key(|l| l.abs_diff(v))
            .unwrap()
    }

    /// The 12-bit U and V FFmpeg gives back at (x, y).
    pub fn chroma_at(&self, x: u32, y: u32) -> (u16, u16) {
        let (u, v) = self.chroma[((y / 16) * (self.width / 16) + x / 16) as usize];
        (widen(u), widen(v))
    }

    /// The 12-bit alpha FFmpeg gives back at (x, y), as the lowest and
    /// highest of the two readings (module note): 0 and 4095 exactly.
    pub fn alpha_range(&self, x: u32, y: u32) -> (u16, u16) {
        let Some(a) = &self.alpha else {
            return (4095, 4095);
        };
        match a[((y / 4) * (self.width / 4) + x / 4) as usize] {
            0 => (0, 0),
            255 => (4095, 4095),
            a => {
                let a = u16::from(a);
                (a << 4, (a << 4) | (a >> 4))
            }
        }
    }
}

/// An 8-bit chroma byte as 12 bits, read either way (both nibbles alike).
fn widen(c: u8) -> u16 {
    assert_eq!(
        c >> 4,
        c & 15,
        "chroma bytes have both nibbles alike (0x{c:02x})"
    );
    (u16::from(c) << 4) | u16::from(c & 15)
}

/// Bits, the first in each byte's lowest (FFmpeg's little-endian reader).
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    fn put(&mut self, value: u32, n: u32) {
        for i in 0..n {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> i) & 1 == 1 {
                *self.bytes.last_mut().unwrap() |= 1 << (self.used % 8);
            }
            self.used += 1;
        }
    }
}

fn le32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// One 4 × 4 luma block: its control word, its samples' bits written.
fn luma_block(samples: &[u16; 16], bits: &mut Bits) -> u32 {
    let lo = *samples.iter().min().unwrap();
    let hi = *samples.iter().max().unwrap();
    if hi - lo <= 3 {
        // 2 bits a sample, high = low + 3: low + (3k + 2) / 3 = low + k.
        let low = lo.min(4092);
        for s in samples {
            bits.put(u32::from(s - low), 2);
        }
        u32::from(low) | (u32::from(low + 3) << 12) | (0x55 << 24)
    } else {
        // 4 bits a sample: the nearest of low + (diff k + 14) / 15.
        let diff = u32::from(hi - lo);
        for s in samples {
            let k = (0..16u32)
                .min_by_key(|k| (u32::from(lo) + (diff * k).div_ceil(15)).abs_diff(u32::from(*s)))
                .unwrap();
            bits.put(k, 4);
        }
        u32::from(lo) | (u32::from(hi) << 12) | (0xFF << 24)
    }
}

/// One frame of `p`, packed as `packing`: a whole packet as a .mov holds it.
pub fn encode(p: &Picture, packing: Packing) -> Vec<u8> {
    let (w, h) = (p.width, p.height);
    let (bw4, bh4, bw16, bh16) = (w / 4, h / 4, w / 16, h / 16);
    let blocks16 = (bw16 * bh16) as usize;
    // Offsets count from the start of what the decoder reads them in: the
    // unpacked payload (LZ4), or the packet itself (stored).
    let base = match packing {
        Packing::Lz4 => 0,
        Packing::Stored => 16,
    };
    // The parts, in order: header, the luma rows' offsets, luma words,
    // chroma offsets, alpha table, chroma data, alpha data, luma bits.
    let rows_at = base + 40;
    let luma_words_at = rows_at + bh4 as usize * 4;
    let chroma_table_at = luma_words_at + (bw4 * bh4) as usize * 4;
    let alpha_table_at = chroma_table_at + blocks16 * 4;
    let chroma_at = alpha_table_at + blocks16 * 8;
    let alpha_data_at = chroma_at + blocks16 * 12;
    let luma_bits_at = alpha_data_at + blocks16 * 16 * 8;

    let mut row_offsets = Vec::new();
    let mut words = Vec::new();
    let mut luma_bits = Vec::new();
    for by in 0..bh4 {
        row_offsets.push(luma_bits.len() as u32);
        let mut bits = Bits::default();
        for bx in 0..bw4 {
            let mut s = [0u16; 16];
            for (i, v) in s.iter_mut().enumerate() {
                *v = p.luma_at(bx * 4 + i as u32 % 4, by * 4 + i as u32 / 4);
            }
            words.push(luma_block(&s, &mut bits));
        }
        luma_bits.extend_from_slice(&bits.bytes);
        // Each row of blocks starts on a word.
        luma_bits.resize(luma_bits.len().next_multiple_of(4), 0);
    }
    // The decoder's reader may look a little past the last row.
    luma_bits.extend_from_slice(&[0; 8]);

    let mut chroma_table = Vec::new();
    let mut chroma = Vec::new();
    for &(u, v) in &p.chroma {
        widen(u);
        widen(v);
        le32(&mut chroma_table, chroma.len() as u32 / 4);
        // Neither 8 × 8 nor escape: one pair of end points, every 4 × 4 the
        // first (choice 0).
        chroma.extend_from_slice(&[0, 0, 0, 0, u, v, u, v, 0, 0, 0, 0]);
    }

    let mut alpha_table = Vec::new();
    let mut alpha_data = Vec::new();
    if let Some(a) = &p.alpha {
        for by in 0..bh16 {
            for bx in 0..bw16 {
                let mut modes = 0u32;
                let mut between = None;
                for sub in 0..16 {
                    let (x, y) = (bx * 4 + sub % 4, by * 4 + sub / 4);
                    let mode = match a[(y * bw4 + x) as usize] {
                        0 => 0,
                        255 => 1,
                        v => {
                            assert!(
                                between.is_none_or(|b| b == v),
                                "one alpha between 0 and 255 a 16 × 16 block"
                            );
                            between = Some(v);
                            2
                        }
                    };
                    modes |= mode << (2 * sub);
                }
                le32(&mut alpha_table, modes);
                le32(&mut alpha_table, alpha_data.len() as u32 / 4);
                // Both end points the value, every choice the first: the
                // same record for each 4 × 4 (module note).
                let v = u64::from(between.unwrap_or(0));
                for _ in 0..16 {
                    alpha_data.extend_from_slice(&(v | v << 8).to_le_bytes());
                }
            }
        }
    }

    let luma_bits_end = luma_bits_at + luma_bits.len();
    // Alpha records are found at chroma's start + this + the block's offset;
    // without alpha, this is set so that the decoder takes the frame as
    // opaque (its test: luma's start - this == the alpha table's start).
    let alpha_base = if p.alpha.is_some() {
        alpha_data_at - chroma_at
    } else {
        luma_bits_at - alpha_table_at
    };
    assert_eq!(
        p.alpha.is_none(),
        luma_bits_at - alpha_base == alpha_table_at,
        "the opaque test reads as meant"
    );
    let mut body = Vec::new();
    for v in [
        w,
        h,
        (chroma_table_at / 4) as u32,
        (luma_words_at / 4) as u32,
        (alpha_table_at / 4) as u32,
        (chroma_at / 4) as u32,
        luma_bits.len() as u32,
        (alpha_base / 4) as u32,
        0,
        luma_bits_end as u32,
    ] {
        le32(&mut body, v);
    }
    let mut put = |at: usize, part: &[u8]| {
        assert!(body.len() + base <= at, "the parts in order");
        body.resize(at - base, 0);
        body.extend_from_slice(part);
    };
    let words: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let rows: Vec<u8> = row_offsets.iter().flat_map(|w| w.to_le_bytes()).collect();
    put(rows_at, &rows);
    put(luma_words_at, &words);
    put(chroma_table_at, &chroma_table);
    put(alpha_table_at, &alpha_table);
    put(chroma_at, &chroma);
    put(alpha_data_at, &alpha_data);
    put(luma_bits_at, &luma_bits);
    assert_eq!(body.len() + base, luma_bits_end);

    let mut out = b"1CLN".to_vec(); // 'NLC1' as a little-endian word
    match packing {
        Packing::Stored => {
            le32(&mut out, (body.len() + 16) as u32);
            le32(&mut out, body.len() as u32);
            le32(&mut out, 2);
            out.extend_from_slice(&body);
        }
        Packing::Lz4 => {
            // One sequence of literals and no match: a token of 15
            // literals, then the rest of the count in bytes of 255 and one
            // less, then the literals.
            let mut packed = Vec::new();
            let n = body.len();
            if n >= 15 {
                packed.push(0xF0);
                let mut rest = n - 15;
                while rest >= 255 {
                    packed.push(255);
                    rest -= 255;
                }
                packed.push(rest as u8);
            } else {
                packed.push((n as u8) << 4);
            }
            packed.extend_from_slice(&body);
            le32(&mut out, n as u32);
            le32(&mut out, packed.len() as u32);
            le32(&mut out, 1);
            out.extend_from_slice(&packed);
        }
    }
    out
}

fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut b = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(payload);
    b
}

fn be(parts: &[u32]) -> Vec<u8> {
    parts.iter().flat_map(|p| p.to_be_bytes()).collect()
}

/// Write `frames` (from `encode`) as a QuickTime film of `fps` (a whole
/// number), as Notch's files are: one video track of `nclc` samples.
pub fn write_mov(path: &Path, (w, h): (u32, u32), fps: u32, frames: &[Vec<u8>], alpha: bool) {
    let ftyp = boxed(
        b"ftyp",
        &[b"qt  ".as_slice(), &be(&[0x200]), b"qt  "].concat(),
    );
    let mdat = boxed(b"mdat", &frames.concat());
    let mut offsets = Vec::new();
    let mut at = (ftyp.len() + 8) as u32;
    for f in frames {
        offsets.push(at);
        at += f.len() as u32;
    }
    let n = frames.len() as u32;
    let matrix = be(&[0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000]);
    let mvhd = boxed(
        b"mvhd",
        &[
            be(&[0, 0, 0, fps, n, 0x10000]),
            vec![1, 0],
            vec![0; 10],
            matrix.clone(),
            vec![0; 24],
            be(&[2]),
        ]
        .concat(),
    );
    let tkhd = boxed(
        b"tkhd",
        &[
            be(&[0xF, 0, 0, 1, 0, n, 0, 0, 0, 0]),
            matrix,
            be(&[w << 16, h << 16]),
        ]
        .concat(),
    );
    let mdhd = boxed(b"mdhd", &[be(&[0, 0, 0, fps, n]), vec![0; 4]].concat());
    let hdlr = boxed(
        b"hdlr",
        &[be(&[0]), b"mhlrvide".to_vec(), vec![0; 13]].concat(),
    );
    let vmhd = boxed(b"vmhd", &[be(&[1]), vec![0; 8]].concat());
    let dinf = boxed(
        b"dinf",
        &boxed(b"dref", &[be(&[0, 1]), boxed(b"alis", &be(&[1]))].concat()),
    );
    let name = b"NotchLC";
    let mut compressor = vec![name.len() as u8];
    compressor.extend_from_slice(name);
    compressor.resize(32, 0);
    let depth: u16 = if alpha { 32 } else { 24 };
    let entry = [
        vec![0; 6],
        vec![0, 1], // data reference 1
        vec![0; 4], // version, revision
        vec![0; 4], // vendor
        be(&[0, 0x400]),
        vec![(w >> 8) as u8, w as u8, (h >> 8) as u8, h as u8],
        be(&[0x48_0000, 0x48_0000, 0]),
        vec![0, 1], // frames a sample
        compressor,
        depth.to_be_bytes().to_vec(),
        vec![0xFF, 0xFF], // no colour table
    ]
    .concat();
    let stsd = boxed(b"stsd", &[be(&[0, 1]), boxed(b"nclc", &entry)].concat());
    let stts = boxed(b"stts", &be(&[0, 1, n, 1]));
    let stsc = boxed(b"stsc", &be(&[0, 1, 1, 1, 1]));
    let mut sizes = be(&[0, 0, n]);
    sizes.extend(be(&frames
        .iter()
        .map(|f| f.len() as u32)
        .collect::<Vec<_>>()));
    let stsz = boxed(b"stsz", &sizes);
    let mut chunks = be(&[0, n]);
    chunks.extend(be(&offsets));
    let stco = boxed(b"stco", &chunks);
    let stbl = boxed(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
    let minf = boxed(b"minf", &[vmhd, hdlr.clone(), dinf, stbl].concat());
    let mdia = boxed(b"mdia", &[mdhd, hdlr, minf].concat());
    let trak = boxed(b"trak", &[tkhd, mdia].concat());
    let moov = boxed(b"moov", &[mvhd, trak].concat());
    std::fs::write(path, [ftyp, mdat, moov].concat()).unwrap();
}

/// A NotchLC film of `frames` copies of `p` at `fps`, packed as `packing`.
pub fn film(path: &Path, p: &Picture, packing: Packing, fps: u32, frames: usize) {
    let f = encode(p, packing);
    write_mov(
        path,
        (p.width, p.height),
        fps,
        &vec![f; frames],
        p.alpha.is_some(),
    );
}
