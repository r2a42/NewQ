//! The text cue's drawing: as before for an old show (pixel for pixel), and
//! fonts, spans, outline, spacing and box.

use super::*;

const SIZE: (u32, u32) = (640, 360);

fn cue(text: &str) -> TextCue {
    let mut c = TextCue::new(None);
    c.text = text.into();
    c.shadow = false;
    c
}

/// Bounding box (x0, y0, x1, y1) of the pixels that aren't transparent.
fn ink(img: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let mut b: Option<(u32, u32, u32, u32)> = None;
    for y in 0..img.height {
        for x in 0..img.width {
            if img.data[((y * img.width + x) * 4 + 3) as usize] > 8 {
                b = Some(match b {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                });
            }
        }
    }
    b
}

#[test]
fn draws_text_on_a_transparent_picture() {
    let img = render(&cue("Hello"), SIZE);
    assert_eq!((img.width, img.height), SIZE);
    assert_eq!(img.data.len(), (SIZE.0 * SIZE.1 * 4) as usize);
    let (x0, y0, x1, y1) = ink(&img).expect("something was drawn");
    assert!(x1 > x0 + 40 && y1 > y0 + 10, "{x0},{y0} {x1},{y1}");
    // Corners stay empty.
    assert_eq!(img.data[3], 0);
}

#[test]
fn empty_text_draws_nothing() {
    assert!(ink(&render(&cue(""), SIZE)).is_none());
    assert!(ink(&render(&cue("  \n "), SIZE)).is_none());
}

#[test]
fn alignment_places_the_text() {
    let mut c = cue("Hello");
    c.align = TextAlign::Center;
    c.valign = TextVAlign::Bottom;
    let (x0, _, x1, y1) = ink(&render(&c, SIZE)).unwrap();
    assert!(((x0 + x1) as f32 / 2.0 - 320.0).abs() < 8.0, "{x0}..{x1}");
    assert!(y1 > 360 * 3 / 4, "bottom aligned, ended at {y1}");

    c.valign = TextVAlign::Top;
    c.align = TextAlign::Left;
    let (x0, y0, _, _) = ink(&render(&c, SIZE)).unwrap();
    assert!(y0 < 360 / 6 && x0 < 640 / 10, "{x0},{y0}");

    c.valign = TextVAlign::Middle;
    c.align = TextAlign::Right;
    let (_, y0, x1, y1) = ink(&render(&c, SIZE)).unwrap();
    assert!(x1 > 640 * 8 / 10, "right aligned, ended at {x1}");
    assert!(((y0 + y1) as f32 / 2.0 - 180.0).abs() < 20.0, "{y0}..{y1}");
}

#[test]
fn long_text_wraps_and_newlines_break() {
    let one = ink(&render(&cue("one two three four five six"), SIZE)).unwrap();
    let mut narrow = cue("one two three four five six");
    narrow.width = 0.3;
    let wrapped = ink(&render(&narrow, SIZE)).unwrap();
    assert!(wrapped.3 - wrapped.1 > (one.3 - one.1) * 3 / 2, "no wrap");
    assert!(
        wrapped.2 - wrapped.0 <= (640.0 * 0.3) as u32 + 2,
        "too wide"
    );

    let two = ink(&render(&cue("a\nb"), SIZE)).unwrap();
    let single = ink(&render(&cue("a b"), SIZE)).unwrap();
    assert!(two.3 - two.1 > single.3 - single.1);
}

#[test]
fn a_word_wider_than_the_line_still_fits() {
    let mut c = cue("Supercalifragilisticexpialidocious");
    c.width = 0.2;
    let (x0, _, x1, _) = ink(&render(&c, SIZE)).unwrap();
    assert!(x1 - x0 <= (640.0 * 0.2) as u32 + 2, "{x0}..{x1}");
}

#[test]
fn colour_and_shadow() {
    let mut c = cue("MMMM");
    c.color = [255, 0, 0, 255];
    let img = render(&c, SIZE);
    let solid: Vec<&[u8]> = img.data.chunks(4).filter(|p| p[3] == 255).collect();
    assert!(!solid.is_empty());
    assert!(solid.iter().all(|p| p[0] > 240 && p[1] < 15 && p[2] < 15));

    // A shadow adds dark pixels around the same letters.
    c.shadow = true;
    let with = render(&c, SIZE);
    let dark = |i: &RgbaImage| i.data.chunks(4).filter(|p| p[3] > 100 && p[0] < 60).count();
    assert_eq!(dark(&img), 0);
    assert!(dark(&with) > 20);
    // Transparent text colour draws nothing visible.
    c.color[3] = 0;
    c.shadow = false;
    assert!(ink(&render(&c, SIZE)).is_none());
}

#[test]
fn bold_thickens_the_letters() {
    let mut c = cue("Hello");
    let weight = |c: &TextCue| -> u32 {
        render(c, SIZE)
            .data
            .chunks(4)
            .map(|p| u32::from(p[3]))
            .sum()
    };
    let light = weight(&c);
    c.bold = true;
    assert!(
        weight(&c) as f32 > light as f32 * 1.15,
        "bold is not heavier"
    );
}

#[test]
fn size_scales_with_the_output() {
    let c = cue("Hello");
    let small = ink(&render(&c, (320, 180))).unwrap();
    let big = ink(&render(&c, (1280, 720))).unwrap();
    let (sw, bw) = (small.2 - small.0, big.2 - big.0);
    assert!((bw as f32 / sw as f32 - 4.0).abs() < 0.3, "{sw} vs {bw}");
}

use crate::show::{TextBox, TextFont, TextOutline, TextSpan};

/// What an old show's text cues are like: each must draw exactly as 0.45.0 did.
fn old_cues() -> Vec<TextCue> {
    let mut out = Vec::new();
    for text in [
        "Hello",
        "one two three four five six seven eight nine ten eleven twelve",
        "a\nb\n\nc  d ",
        "Supercalifragilisticexpialidocious",
        "Symbols ✓ ★ → and AVA kerning",
    ] {
        for (align, valign) in [
            (TextAlign::Center, TextVAlign::Bottom),
            (TextAlign::Left, TextVAlign::Top),
            (TextAlign::Right, TextVAlign::Middle),
        ] {
            for (bold, shadow) in [(false, false), (true, true), (false, true)] {
                let mut c = TextCue::new(None);
                c.text = text.into();
                c.align = align;
                c.valign = valign;
                c.bold = bold;
                c.shadow = shadow;
                c.width = 0.4;
                c.color = [200, 180, 40, 200];
                out.push(c);
            }
        }
    }
    let mut c = TextCue::new(None);
    c.size = 0.2;
    c.width = 1.0;
    out.push(c);
    out
}

#[test]
fn an_old_show_draws_exactly_as_before() {
    for c in old_cues() {
        for size in [SIZE, (1280, 720), (333, 777)] {
            let now = render(&c, size);
            let then = legacy::render(&c, size);
            assert!(
                now.data == then.data,
                "{:?} at {size:?} draws differently",
                (&c.text, c.align, c.valign, c.bold, c.shadow)
            );
        }
    }
}

#[test]
fn a_later_newqs_text_settings_are_read_leniently() {
    let mut c = TextCue::new(None);
    c.text = "Hi".into();
    let mut v = serde_json::to_value(&c).unwrap();
    // A font and spans with what this NewQ doesn't know, and an outline
    // written as something else: read as far as known (the cue still plays).
    v["font"] = serde_json::json!({"family": "Inter", "weight": 400, "variation": {"wdth": 80}});
    v["spans"] = serde_json::json!([
        {"from": 0, "to": 1, "bold": true, "underline": "wavy"},
        "a span of a later kind",
    ]);
    v["outline"] = serde_json::json!("glow");
    v["background"] = serde_json::json!({"color": [0, 0, 0, 255], "padding": 0.1, "radius": 4});
    let c: TextCue = serde_json::from_value(v).unwrap();
    assert_eq!(c.font.family, "Inter");
    assert_eq!(c.spans.len(), 1);
    assert_eq!(c.spans[0].bold, Some(true));
    assert!(c.outline.is_none());
    assert_eq!(c.background.unwrap().padding, 0.1);
}

fn span(from: u32, to: u32) -> TextSpan {
    TextSpan {
        from,
        to,
        ..TextSpan::default()
    }
}

/// The opacity summed over columns `x0..x1`.
fn weight_in(img: &RgbaImage, x0: u32, x1: u32) -> u32 {
    (0..img.height)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .map(|(x, y)| u32::from(img.data[((y * img.width + x) * 4 + 3) as usize]))
        .sum()
}

#[test]
fn a_span_styles_only_its_words() {
    let mut c = cue("aaaa bbbb");
    c.align = TextAlign::Left;
    let plain = render(&c, SIZE);
    let (left, _, right, _) = ink(&plain).unwrap();
    let mid = left + (right - left) / 2;
    // Bold over the second word only: heavier on the right, the same on the left.
    c.spans = vec![TextSpan {
        bold: Some(true),
        ..span(5, 9)
    }];
    let bold = render(&c, SIZE);
    assert_eq!(weight_in(&bold, 0, mid - 4), weight_in(&plain, 0, mid - 4));
    assert!(weight_in(&bold, mid, 640) as f32 > weight_in(&plain, mid, 640) as f32 * 1.1);

    // Colour: the first word red, the rest white.
    c.spans = vec![TextSpan {
        color: Some([255, 0, 0, 255]),
        ..span(0, 4)
    }];
    let img = render(&c, SIZE);
    let solid = |x0: u32, x1: u32| -> Vec<[u8; 4]> {
        (0..img.height)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .map(|(x, y)| {
                let i = ((y * img.width + x) * 4) as usize;
                [
                    img.data[i],
                    img.data[i + 1],
                    img.data[i + 2],
                    img.data[i + 3],
                ]
            })
            .filter(|p| p[3] == 255)
            .collect()
    };
    let first = solid(0, mid - 4);
    assert!(!first.is_empty() && first.iter().all(|p| p[0] > 240 && p[1] < 15));
    let second = solid(mid, 640);
    assert!(!second.is_empty() && second.iter().all(|p| p[1] > 240));

    // Size: the second word twice as big, so the line is taller and wider.
    c.spans = vec![TextSpan {
        size: Some(2.0),
        ..span(5, 9)
    }];
    let big = ink(&render(&c, SIZE)).unwrap();
    let small = ink(&plain).unwrap();
    assert!(
        big.3 - big.1 > (small.3 - small.1) * 3 / 2,
        "{big:?} vs {small:?}"
    );
    assert!(big.2 - big.0 > (small.2 - small.0) * 5 / 4);
}

#[test]
fn spans_past_the_end_or_from_a_bad_file_draw_safely() {
    let mut c = cue("Hi");
    c.spans = vec![
        TextSpan {
            size: Some(f32::NAN),
            bold: Some(true),
            ..span(0, 99)
        },
        TextSpan {
            size: Some(1e30),
            ..span(7, 3)
        },
    ];
    c.letter_spacing = f32::NAN;
    c.line_spacing = f32::INFINITY;
    c.outline = Some(TextOutline {
        width: f32::NAN,
        ..TextOutline::default()
    });
    c.background = Some(TextBox {
        padding: -5.0,
        ..TextBox::default()
    });
    assert!(ink(&render(&c, SIZE)).is_some());
}

#[test]
fn italic_leans_the_letters() {
    let mut c = cue("I");
    c.size = 0.5;
    let upright = render(&c, SIZE);
    c.italic = true;
    let leaning = render(&c, SIZE);
    // The top of an italic I is further right than its foot.
    let row_x = |img: &RgbaImage, y: u32| -> Option<u32> {
        (0..img.width).find(|&x| img.data[((y * img.width + x) * 4 + 3) as usize] > 128)
    };
    let (_, y0, _, y1) = ink(&upright).unwrap();
    let (top, foot) = (y0 + 4, y1 - 4);
    let lean = |img: &RgbaImage| row_x(img, top).unwrap() as i32 - row_x(img, foot).unwrap() as i32;
    assert!(
        lean(&leaning) - lean(&upright) > 10,
        "{} vs {}",
        lean(&leaning),
        lean(&upright)
    );
}

#[test]
fn an_outline_rings_the_letters() {
    let mut c = cue("O");
    c.size = 0.4;
    c.color = [255, 255, 255, 255];
    let plain = ink(&render(&c, SIZE)).unwrap();
    c.outline = Some(TextOutline {
        color: [255, 0, 0, 255],
        width: 0.05,
    });
    let img = render(&c, SIZE);
    let ringed = ink(&img).unwrap();
    let r = (0.05 * 0.4 * 360.0) as u32; // 7 px
    assert!(
        ringed.0 + r - 2 <= plain.0 && ringed.2 >= plain.2 + r - 2,
        "{plain:?} {ringed:?}"
    );
    let red = img
        .data
        .chunks(4)
        .filter(|p| p[3] == 255 && p[0] > 240 && p[1] < 15)
        .count();
    assert!(red > 500, "{red} red pixels");
    // The letters stay white over it.
    assert!(img.data.chunks(4).any(|p| p[3] == 255 && p[1] > 240));
}

#[test]
fn a_box_is_filled_behind_the_words() {
    let mut c = cue("Hello");
    c.valign = TextVAlign::Middle;
    let words = ink(&render(&c, SIZE)).unwrap();
    c.background = Some(TextBox {
        color: [0, 0, 255, 255],
        padding: 0.5,
    });
    let img = render(&c, SIZE);
    let boxed = ink(&img).unwrap();
    assert!(boxed.0 + 8 < words.0 && boxed.2 > words.2 + 8);
    assert!(boxed.1 + 8 < words.1 && boxed.3 > words.3 + 8);
    let at = |x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [
            img.data[i],
            img.data[i + 1],
            img.data[i + 2],
            img.data[i + 3],
        ]
    };
    assert_eq!(at(boxed.0 + 2, boxed.1 + 2), [0, 0, 255, 255]);
    assert_eq!(at(0, 0), [0, 0, 0, 0]);
}

#[test]
fn letter_and_line_spacing() {
    let mut c = cue("Hello");
    let tight = ink(&render(&c, SIZE)).unwrap();
    c.letter_spacing = 0.2;
    let wide = ink(&render(&c, SIZE)).unwrap();
    // Four gaps of a fifth of the size each.
    let grew = (wide.2 - wide.0) as i32 - (tight.2 - tight.0) as i32;
    let gap = (0.2 * 0.07 * 360.0f32 * 4.0) as i32;
    assert!((grew - gap).abs() <= 3, "{grew} vs {gap}");
    // Still centred (no room after the last letter).
    let mid = |b: (u32, u32, u32, u32)| (b.0 + b.2) as i32 / 2;
    assert!((mid(wide) - mid(tight)).abs() <= 2);

    let mut c = cue("a\nb");
    let one = ink(&render(&c, SIZE)).unwrap();
    c.line_spacing = 2.0;
    let two = ink(&render(&c, SIZE)).unwrap();
    assert!(two.3 - two.1 > (one.3 - one.1) * 3 / 2);
}

#[test]
fn a_font_file_draws_in_its_font() {
    let dir = crate::fonts::tests::test_dir("text_file");
    let file = crate::fonts::tests::hack_file(&dir);
    // Hack is monospaced: "iiii" is nearly as wide as "MMMM", unlike in NewQ's own font.
    let width = |text: &str, f: Option<&Path>| {
        let b = ink(&render_with(&cue(text), SIZE, f)).unwrap();
        (b.2 - b.0) as f32
    };
    let (ii, mm) = (width("iiii", Some(&file)), width("MMMM", Some(&file)));
    assert!((ii / mm) > 0.8, "{ii} vs {mm}");
    let (ii, mm) = (width("iiii", None), width("MMMM", None));
    assert!((ii / mm) < 0.6, "{ii} vs {mm}");
}

#[test]
fn a_font_this_computer_lacks_draws_in_newqs_own() {
    let mut c = cue("Hello there");
    c.bold = true;
    let own = render(&c, SIZE);
    c.font = TextFont {
        family: "No Such Family 7f3a".into(),
        ..TextFont::default()
    };
    // Never a blank: the very same picture as in NewQ's own font.
    assert!(render(&c, SIZE).data == own.data);
    // A font file that can't be read: the same.
    let dir = crate::fonts::tests::test_dir("text_bad_file");
    let bad = dir.join("bad.ttf");
    std::fs::write(&bad, b"nope").unwrap();
    c.font = TextFont::default();
    assert!(render_with(&c, SIZE, Some(&bad)).data == own.data);
}

#[test]
fn a_family_installed_here_draws_with_its_bold_face() {
    // One of these is on most computers; where none is, this is skipped.
    let lib = crate::fonts::system();
    let Some(family) = ["DejaVu Sans", "Arial", "Helvetica", "Segoe UI"]
        .into_iter()
        .find(|f| {
            lib.family(f)
                .is_some_and(|f| f.styles.iter().any(|s| s.weight >= 700))
        })
    else {
        eprintln!("skipped: no family with a bold face here");
        return;
    };
    let mut c = cue("Hello");
    c.font = TextFont {
        family: family.into(),
        ..TextFont::default()
    };
    let faces = crate::fonts::faces_for(&c.font, None, [true; 4]);
    assert!(faces.fell_back.is_none());
    let (_, fake, _) = faces.face(true, false);
    assert!(!fake, "{family} has a bold face: no thickening");
    let regular = render(&c, SIZE);
    c.bold = true;
    let bold = render(&c, SIZE);
    let sum = |i: &RgbaImage| i.data.chunks(4).map(|p| u32::from(p[3])).sum::<u32>();
    assert!(sum(&bold) > sum(&regular));
    assert!(render(&cue("Hello"), SIZE).data != regular.data);
}

/// A show as 0.45.0 wrote it, with a bold text cue.
const OLD_SHOW: &str = r#"{"version":1,"name":"Old","outputs":[{"id":1,"name":"Main",
 "display":null,"fullscreen":false,"enabled":true,"test_pattern":false}],"panic_fade":1.0,
 "next_id":11,"cues":[{"id":10,"number":"1","name":"Title","notes":"","pre_wait":0.0,
 "continue_mode":"DoNotContinue","kind":{"Text":{"text":"Act One\nThe Storm","size":0.09,
 "color":[255,220,120,255],"align":"Center","valign":"Bottom","width":0.8,"shadow":true,
 "bold":true,"media":{"file":"","output":1,"layer":0,"fit":"Stretch","transition":"FadeIn",
 "fade_in":0.5,"fade_out":0.5,"curve":"SCurve","opacity":1.0,"volume_db":0.0,"start":0.0,
 "end":null,"loop_media":false,"hold_last_frame":false}}}}]}"#;

#[test]
fn an_old_show_file_loads_draws_as_before_and_writes_no_new_setting() {
    let dir = crate::fonts::tests::test_dir("old_show");
    let path = dir.join("old.newq");
    std::fs::write(&path, OLD_SHOW).unwrap();
    let show = crate::show::Show::load(&path).expect("loads");
    let crate::show::CueKind::Text(t) = &show.cues[0].kind else {
        panic!("a text cue: {:?}", show.cues[0].kind)
    };
    // `bold` keeps its meaning; everything new is at its default.
    assert!(t.bold && t.shadow);
    assert!(!t.italic && t.font.is_default() && t.spans.is_empty());
    assert!(t.outline.is_none() && t.background.is_none());
    assert_eq!((t.letter_spacing, t.line_spacing), (0.0, 1.0));
    assert!(t.media.file.as_os_str().is_empty(), "no font file");
    assert!(
        show.cues[0].kind.linked_media().is_none(),
        "no media to send"
    );
    // Drawn exactly as 0.45.0 drew it.
    for size in [(1920, 1080), (640, 360)] {
        assert!(render(t, size).data == legacy::render(t, size).data);
    }
    // Written back: none of the new settings (an older NewQ reads it as it was).
    let v = serde_json::to_value(&show).unwrap();
    let written = v["cues"][0]["kind"]["Text"].as_object().unwrap();
    for key in [
        "italic",
        "font",
        "spans",
        "outline",
        "letter_spacing",
        "line_spacing",
        "background",
    ] {
        assert!(!written.contains_key(key), "{key} written: {written:?}");
    }
    assert_eq!(written["bold"], true);
    // A new text cue writes none of them either.
    let v = serde_json::to_value(TextCue::new(None)).unwrap();
    for key in ["italic", "font", "spans", "outline", "letter_spacing"] {
        assert!(v.get(key).is_none(), "{key}");
    }
    assert!(v.get("line_spacing").is_none() && v.get("background").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_letter_is_drawn_bigger_than_twice_the_picture() {
    // A span at the most (10x) of a cue at its most (the whole height) on a
    // 4K display: capped at twice the picture, so a glyph's box is bounded.
    let h = 2160;
    let px = h as f32;
    let s = capped_scale(px, crate::show::text_style::span_scale(Some(10.0)), h);
    assert!(px * s <= MOST_GLYPH * h as f32 + 0.5, "{}", px * s);
    // Nor over 4096 px on a big picture (8K: twice its height is 8640).
    let big = capped_scale(432.0, 10.0, 4320);
    assert!(432.0 * big <= MOST_GLYPH_PX + 0.5, "{}", 432.0 * big);
    // Below the cap, a span's size is its own.
    assert_eq!(capped_scale(100.0, 1.5, 1080), 1.5);
    // The cue's own size is never made smaller, at any height (the
    // smallest picture is 2 high, its letters 4 px).
    for h in [2, 3, 7, 360, 1080, 4320] {
        for size in [0.005, 0.1, 1.0] {
            let px = (size * h as f32).max(4.0);
            assert_eq!(capped_scale(px, 1.0, h), 1.0, "{h} {size}");
        }
    }
    // Not finite: the span's size reads as none (1).
    let nan = crate::show::text_style::span_scale(Some(f32::NAN));
    assert_eq!(capped_scale(px, nan, h), 1.0);
}

#[test]
fn a_huge_span_on_a_small_picture_draws_in_bounds() {
    let mut c = cue("Wwwwwwwwww");
    c.size = 1.0;
    c.spans = vec![crate::show::TextSpan {
        from: 0,
        to: 10,
        size: Some(10.0),
        bold: Some(true),
        ..Default::default()
    }];
    c.outline = Some(crate::show::TextOutline::default());
    let img = render(&c, (320, 180));
    assert_eq!((img.width, img.height), (320, 180));
}
