//! A text cue's look beyond its size and colour: its font, the styled spans
//! of its words (bold, italic, colour and size per character), an outline,
//! letter and line spacing and a box behind it. Drawn by `crate::text`.
//!
//! Spans are kept as ranges of characters (never bytes, so no edit can cut a
//! character in two), each with the settings it changes from the cue's own.
//! The ranges are tidied by going through one style per character
//! (`per_char`, `from_chars`): a hand-written file with spans that overlap,
//! run past the end or change nothing is read without trouble.

use serde::{Deserialize, Serialize};

/// The weight of a regular face (CSS's numbers: 100 thin … 900 black).
pub const REGULAR: u16 = 400;
/// The weight bold asks for, at least.
pub const BOLD: u16 = 700;

/// Which font a text cue is drawn in. The font file, when the cue has one,
/// is its media's `file` (so it travels and is relinked as media is).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextFont {
    /// A family installed on the computer, or in the cue's font file. Empty:
    /// NewQ's own font (or the font file's first family).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub family: String,
    /// The face's weight (`REGULAR`, `BOLD`…).
    #[serde(skip_serializing_if = "is_regular")]
    pub weight: u16,
}

fn is_regular(w: &u16) -> bool {
    *w == REGULAR
}

impl Default for TextFont {
    fn default() -> Self {
        TextFont {
            family: String::new(),
            weight: REGULAR,
        }
    }
}

impl TextFont {
    pub fn is_default(&self) -> bool {
        *self == TextFont::default()
    }

    /// The weight, within what a font can have.
    pub fn weight(&self) -> u16 {
        self.weight.clamp(1, 1000)
    }
}

/// The weight that bold makes of `base`: a bold face, or the next heavier.
pub fn bolder(base: u16) -> u16 {
    if base >= BOLD {
        900
    } else {
        BOLD.max(base + 300).min(900)
    }
}

/// A run of characters styled apart from the rest of the cue: what it sets
/// differently (each None: as the cue).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextSpan {
    /// The first character (counted in characters, not bytes).
    pub from: u32,
    /// The character after the last.
    pub to: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// Straight RGBA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 4]>,
    /// A multiple of the cue's size (1.5: half as big again).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
}

/// What a span sets: one character's differences from the cue.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpanStyle {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub color: Option<[u8; 4]>,
    pub size: Option<f32>,
}

impl SpanStyle {
    pub fn is_plain(&self) -> bool {
        *self == SpanStyle::default()
    }

    fn of(s: &TextSpan) -> SpanStyle {
        SpanStyle {
            bold: s.bold,
            italic: s.italic,
            color: s.color,
            size: s.size.filter(|x| x.is_finite() && *x > 0.0),
        }
    }

    /// `over`'s settings where it has them, else this one's.
    fn under(self, over: SpanStyle) -> SpanStyle {
        SpanStyle {
            bold: over.bold.or(self.bold),
            italic: over.italic.or(self.italic),
            color: over.color.or(self.color),
            size: over.size.or(self.size),
        }
    }
}

/// The smallest and largest multiple of the cue's size a span can be.
pub const SPAN_SIZE: (f32, f32) = (0.1, 10.0);

/// A span's size multiple, made safe to draw with (a file's NaN or zero is 1).
pub fn span_scale(size: Option<f32>) -> f32 {
    match size {
        Some(x) if x.is_finite() && x > 0.0 => x.clamp(SPAN_SIZE.0, SPAN_SIZE.1),
        _ => 1.0,
    }
}

/// Each of `len` characters' style from `spans` (a later span wins where two
/// overlap; what lies past the end is left out).
pub fn per_char(spans: &[TextSpan], len: usize) -> Vec<SpanStyle> {
    let mut out = vec![SpanStyle::default(); len];
    for s in spans {
        let from = (s.from as usize).min(len);
        let to = (s.to as usize).min(len);
        if from >= to {
            continue;
        }
        let style = SpanStyle::of(s);
        for c in &mut out[from..to] {
            *c = c.under(style);
        }
    }
    out
}

/// The spans that give `chars` their styles: as few as can, in order.
pub fn from_chars(chars: &[SpanStyle]) -> Vec<TextSpan> {
    let mut out: Vec<TextSpan> = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        if c.is_plain() {
            continue;
        }
        let i = i as u32;
        match out.last_mut() {
            Some(last) if last.to == i && SpanStyle::of(last) == *c => last.to = i + 1,
            _ => out.push(TextSpan {
                from: i,
                to: i + 1,
                bold: c.bold,
                italic: c.italic,
                color: c.color,
                size: c.size,
            }),
        }
    }
    out
}

/// `spans` tidied for a text of `len` characters.
#[cfg(test)]
pub fn normalize(spans: &[TextSpan], len: usize) -> Vec<TextSpan> {
    from_chars(&per_char(spans, len))
}

/// Change the style of characters `range` (of a text of `len`) with `change`.
pub fn restyle(
    spans: &mut Vec<TextSpan>,
    len: usize,
    range: std::ops::Range<usize>,
    change: impl Fn(&mut SpanStyle),
) {
    let mut chars = per_char(spans, len);
    let to = range.end.min(len);
    for c in chars.iter_mut().take(to).skip(range.start) {
        change(c);
    }
    *spans = from_chars(&chars);
}

/// Keep `spans` on the same words when the text changes from `old` to
/// `new`: the characters before and after the change keep their styles, and
/// typed characters take the style of the one before them (of the one after,
/// at the very start). `cursor`, where the text box's cursor is after the
/// edit (in characters), says where the change was when the words alone
/// can't (a letter typed into a run of the same letter).
pub fn follow_edit(spans: &mut Vec<TextSpan>, old: &str, new: &str, cursor: Option<usize>) {
    if spans.is_empty() || old == new {
        return;
    }
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let short = a.len().min(b.len());
    // The words alone: the longest same start and end.
    let most_prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let most_suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(short)
        .take_while(|(x, y)| x == y)
        .count();
    let (prefix, suffix) = if most_prefix + most_suffix > short {
        // They overlap: letters put in or taken out of a run of the same
        // letters, which could be anywhere in it. The cursor says where (what
        // was typed ends at it; what was deleted starts there); without it,
        // at the end of the run. (Where they don't overlap the words say it
        // all, and a cursor egui put back on its own undo is not asked.)
        let least_prefix = short - most_suffix;
        let at = cursor.map_or(most_prefix, |c| {
            c.min(b.len())
                .saturating_sub(b.len().saturating_sub(a.len()))
        });
        let prefix = at.clamp(least_prefix, most_prefix);
        (prefix, short - prefix)
    } else {
        (most_prefix, most_suffix)
    };
    let chars = per_char(spans, a.len());
    let typed = b.len() - prefix - suffix;
    let like = if prefix > 0 {
        chars[prefix - 1]
    } else {
        chars
            .get(a.len() - suffix)
            .or(chars.first())
            .copied()
            .unwrap_or_default()
    };
    let mut out = Vec::with_capacity(b.len());
    out.extend_from_slice(&chars[..prefix]);
    out.extend(std::iter::repeat_n(like, typed));
    out.extend_from_slice(&chars[a.len() - suffix..]);
    *spans = from_chars(&out);
}

/// A line drawn round the letters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextOutline {
    /// Straight RGBA.
    pub color: [u8; 4],
    /// How thick, as a fraction of the cue's size.
    pub width: f32,
}

impl Default for TextOutline {
    fn default() -> Self {
        TextOutline {
            color: [0, 0, 0, 255],
            width: 0.06,
        }
    }
}

/// The thickest an outline can be, as a fraction of the size.
pub const OUTLINE_MOST: f32 = 0.3;

/// A box filled behind the words, so they read over anything.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextBox {
    /// Straight RGBA.
    pub color: [u8; 4],
    /// Room round the words, as a fraction of the cue's size.
    pub padding: f32,
}

impl Default for TextBox {
    fn default() -> Self {
        TextBox {
            color: [0, 0, 0, 170],
            padding: 0.3,
        }
    }
}

/// The most room a box can leave round the words, as a fraction of the size.
pub const PADDING_MOST: f32 = 3.0;

/// Letter spacing's range, as a fraction of the size.
pub const LETTER_SPACING: (f32, f32) = (-0.3, 2.0);
/// Line spacing's range, as a multiple of the font's own.
pub const LINE_SPACING: (f32, f32) = (0.3, 5.0);

/// `x` if it is a number, else `default`, within `lo..=hi` (constants).
pub fn sane(x: f32, default: f32, lo: f32, hi: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        default
    }
}

pub(super) fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

pub(super) fn one() -> f32 {
    1.0
}

pub(super) fn is_one(x: &f32) -> bool {
    *x == 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold(from: u32, to: u32) -> TextSpan {
        TextSpan {
            from,
            to,
            bold: Some(true),
            ..TextSpan::default()
        }
    }

    #[test]
    fn spans_are_tidied() {
        // Overlapping, past the end, empty, and nothing set: one span.
        let spans = [
            bold(0, 3),
            bold(2, 5),
            TextSpan {
                from: 4,
                to: 99,
                ..TextSpan::default()
            },
            bold(7, 7),
        ];
        assert_eq!(normalize(&spans, 6), vec![bold(0, 5)]);
        // Inverted and out of the text: nothing.
        assert!(normalize(&[bold(5, 2), bold(10, 12)], 6).is_empty());
        // A later span wins where they overlap.
        let red = TextSpan {
            from: 1,
            to: 2,
            color: Some([255, 0, 0, 255]),
            bold: Some(false),
            ..TextSpan::default()
        };
        let n = normalize(&[bold(0, 3), red], 3);
        assert_eq!(n.len(), 3);
        assert_eq!(n[1].bold, Some(false));
        assert_eq!(n[1].color, Some([255, 0, 0, 255]));
    }

    #[test]
    fn restyling_splits_and_joins() {
        let mut spans = vec![bold(0, 4)];
        restyle(&mut spans, 10, 2..6, |s| s.italic = Some(true));
        assert_eq!(spans.len(), 3);
        assert_eq!((spans[1].from, spans[1].to), (2, 4));
        assert_eq!(spans[1].italic, Some(true));
        assert_eq!((spans[2].from, spans[2].to), (4, 6));
        restyle(&mut spans, 10, 0..10, |s| *s = SpanStyle::default());
        assert!(spans.is_empty());
    }

    #[test]
    fn a_letter_typed_into_a_run_of_it_goes_where_the_cursor_says() {
        // "aaa" with the last two bold; an "a" typed at the start is plain
        // (the one after it is), not a bold one at the end.
        let mut spans = vec![bold(1, 3)];
        follow_edit(&mut spans, "aaa", "aaaa", Some(1));
        assert_eq!(spans, vec![bold(2, 4)]);
        // Typed after the plain one, before the bold ones: plain too.
        let mut spans = vec![bold(1, 3)];
        follow_edit(&mut spans, "aaa", "aaaa", Some(2));
        assert_eq!(spans, vec![bold(2, 4)]);
        // Typed at the end: bold, as the one before it.
        let mut spans = vec![bold(1, 3)];
        follow_edit(&mut spans, "aaa", "aaaa", Some(4));
        assert_eq!(spans, vec![bold(1, 4)]);
        // A deletion at the start (Delete key, the cursor stays at 0): the
        // plain one goes.
        let mut spans = vec![bold(1, 3)];
        follow_edit(&mut spans, "aaa", "aa", Some(0));
        assert_eq!(spans, vec![bold(0, 2)]);
        // A cursor past the end is read as the end.
        let mut spans = vec![bold(1, 3)];
        follow_edit(&mut spans, "aaa", "aaaa", Some(99));
        assert_eq!(spans, vec![bold(1, 4)]);
    }

    #[test]
    fn an_undo_in_the_box_keeps_the_spans_whatever_the_cursor() {
        // "world" bold in "HelXlo world"; the box's Ctrl+Z takes the X out
        // and puts back a cursor from before (at 11): "world" stays bold.
        let mut spans = vec![bold(7, 12)];
        follow_edit(&mut spans, "HelXlo world", "Hello world", Some(11));
        assert_eq!(spans, vec![bold(6, 11)]);
        // The review's call as it stands: bold(6, 11) is " worl" there.
        let mut spans = vec![bold(6, 11)];
        follow_edit(&mut spans, "HelXlo world", "Hello world", Some(11));
        assert_eq!(spans, vec![bold(5, 10)]);
    }

    #[test]
    fn spans_follow_the_words_through_an_edit() {
        // "Hello world" with "world" bold.
        let mut spans = vec![bold(6, 11)];
        follow_edit(&mut spans, "Hello world", "Oh, hello world", None);
        assert_eq!(spans, vec![bold(10, 15)]);
        // Typing at the end of the bold word carries on in bold.
        follow_edit(&mut spans, "Oh, hello world", "Oh, hello worlds!", None);
        assert_eq!(spans, vec![bold(10, 17)]);
        // Deleting into it shortens it.
        follow_edit(&mut spans, "Oh, hello worlds!", "Oh, hello wor", None);
        assert_eq!(spans, vec![bold(10, 13)]);
        // Many-byte characters count as one each.
        let mut spans = vec![bold(1, 2)];
        follow_edit(&mut spans, "aéb", "ééaéb", None);
        assert_eq!(spans, vec![bold(3, 4)]);
        // All of it replaced: what is typed takes the first character's style.
        let mut spans = vec![bold(0, 1)];
        follow_edit(&mut spans, "a", "xyz", None);
        assert_eq!(spans, vec![bold(0, 3)]);
    }

    #[test]
    fn numbers_from_a_file_are_made_safe() {
        assert_eq!(span_scale(Some(f32::NAN)), 1.0);
        assert_eq!(span_scale(Some(0.0)), 1.0);
        assert_eq!(span_scale(Some(1e9)), SPAN_SIZE.1);
        assert_eq!(sane(f32::NAN, 1.0, 0.3, 5.0), 1.0);
        assert_eq!(sane(-9.0, 1.0, 0.3, 5.0), 0.3);
        assert_eq!(bolder(400), 700);
        assert_eq!(bolder(300), 700);
        assert_eq!(bolder(500), 800);
        assert_eq!(bolder(700), 900);
        let f = TextFont {
            weight: 0,
            ..TextFont::default()
        };
        assert_eq!(f.weight(), 1);
    }
}
