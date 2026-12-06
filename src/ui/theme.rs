//! The look of the control window, in one place: a few type sizes, spacing,
//! corner radii, button heights and a restrained palette (one accent, the
//! status colours and greys), applied to egui's `Style` by `apply`, which
//! `ui::setup_style` calls for the main window and each pop-out.
//!
//! Calm and dark, for a dark booth: dark greys with text that reads well on
//! them, one blue accent for what is chosen, green for GO and what plays,
//! amber for what stands by or waits, red for STOP ALL and errors. Drawings
//! of data (the room plan, the timeline's lanes, camera alignment) keep their
//! own colours; everything else takes these.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Vec2};

/// The type scale: these sizes and no others.
pub mod size {
    /// Column titles, captions, small print.
    pub const CAPTION: f32 = 11.0;
    /// Body text, buttons, the cue list's rows.
    pub const BODY: f32 = 13.5;
    /// A pane's or a section's heading.
    pub const HEADING: f32 = 17.0;
    /// What GO fires next, in the transport.
    pub const TITLE: f32 = 22.0;
    /// The GO button's word.
    pub const DISPLAY: f32 = 32.0;
}

/// Spacing, in points.
pub mod space {
    pub const XS: f32 = 2.0;
    pub const S: f32 = 4.0;
    pub const M: f32 = 8.0;
    pub const L: f32 = 12.0;
}

/// Corner radii.
pub mod radius {
    /// Buttons, fields, rows, chips.
    pub const SMALL: u8 = 4;
    /// Windows, menus, panels' cards.
    pub const MEDIUM: u8 = 6;
    /// The GO button.
    pub const LARGE: u8 = 10;
}

/// An ordinary button's height.
pub const BUTTON_H: f32 = 22.0;
/// The transport's buttons beside GO (Pause, Show mode, STOP ALL).
pub const TRANSPORT_H: f32 = 44.0;

// ---- The palette ----

/// The window behind everything.
pub const BG: Color32 = Color32::from_rgb(26, 28, 32);
/// Inset: fields, the picture's surround, a bar's track.
pub const INSET: Color32 = Color32::from_rgb(17, 19, 22);
/// A row of a list, faintly lifted from the window.
pub const ROW: Color32 = Color32::from_rgb(32, 35, 40);
/// A button at rest.
pub const RAISED: Color32 = Color32::from_rgb(44, 48, 55);
/// A button under the pointer.
pub const HOVER: Color32 = Color32::from_rgb(55, 60, 69);
/// A button being pressed.
pub const PRESSED: Color32 = Color32::from_rgb(64, 70, 80);
/// Lines between things.
pub const BORDER: Color32 = Color32::from_rgb(52, 56, 64);

/// Text: the strongest (names, values), ordinary, and quiet (labels, hints).
/// Quiet text is still 5:1 on `BG`.
pub const TEXT_STRONG: Color32 = Color32::from_rgb(236, 238, 241);
pub const TEXT: Color32 = Color32::from_rgb(200, 204, 210);
pub const TEXT_WEAK: Color32 = Color32::from_rgb(140, 147, 157);

/// The one accent: what is chosen, links, focus.
pub const ACCENT: Color32 = Color32::from_rgb(77, 148, 235);
/// A chosen row's or button's fill.
pub const ACCENT_FILL: Color32 = Color32::from_rgb(33, 66, 107);

/// GO, and what is ready.
pub const GO: Color32 = Color32::from_rgb(40, 160, 72);
/// What plays: a playing cue's bar.
pub const PLAYING: Color32 = Color32::from_rgb(46, 138, 82);
/// What stands by: the playhead, what GO fires next.
pub const STANDBY: Color32 = Color32::from_rgb(232, 190, 72);
/// A pre-wait counting down, a fade out.
pub const WAITING: Color32 = Color32::from_rgb(176, 128, 40);
/// Something to look at.
pub const WARNING: Color32 = Color32::from_rgb(234, 164, 62);
/// Something wrong.
pub const ERROR: Color32 = Color32::from_rgb(232, 86, 76);
/// STOP ALL.
pub const STOP: Color32 = Color32::from_rgb(196, 52, 46);

/// How serious a status-bar message is, and its colour and mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// All is well (ffmpeg found, timecode coming in).
    Good,
    /// Worth knowing (the show file, the sound device).
    Info,
    /// Worth a look (copying media, a time-of-day cue coming).
    Warning,
    /// Something is wrong (no sound device, no graphics driver).
    Error,
}

impl Level {
    pub fn color(self) -> Color32 {
        match self {
            Level::Good => GO,
            Level::Info => TEXT,
            Level::Warning => WARNING,
            Level::Error => ERROR,
        }
    }

    /// The mark in front of a message of this level.
    pub fn mark(self) -> &'static str {
        match self {
            Level::Good => "✔",
            Level::Info => "ℹ",
            Level::Warning => "⚠",
            Level::Error => "⛔",
        }
    }
}

/// A small, quiet caption: a column's or a read-out's title.
pub fn caption(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text)
        .size(size::CAPTION)
        .color(TEXT_WEAK)
}

/// `text` laid out on one line no wider than `width`, cut short with "…"
/// where it doesn't fit (`galley.elided` says so).
pub fn one_line(
    ui: &egui::Ui,
    text: String,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    ui.painter().layout_job(job)
}

/// Sets the window's style from the tokens above.
pub fn apply(ctx: &egui::Context) {
    ctx.global_style_mut(|s| {
        s.text_styles = [
            (
                TextStyle::Small,
                FontId::new(size::CAPTION, FontFamily::Proportional),
            ),
            (
                TextStyle::Body,
                FontId::new(size::BODY, FontFamily::Proportional),
            ),
            (
                TextStyle::Button,
                FontId::new(size::BODY, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(size::HEADING, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(12.5, FontFamily::Monospace),
            ),
        ]
        .into();

        let sp = &mut s.spacing;
        sp.item_spacing = Vec2::new(space::M, 6.0);
        sp.button_padding = Vec2::new(10.0, space::S);
        sp.interact_size.y = BUTTON_H;
        sp.menu_margin = Margin::same(6);
        sp.window_margin = Margin::same(12);
        // Scroll bars that stay in sight, so a pane with more below says so.
        sp.scroll = egui::style::ScrollStyle {
            bar_width: 8.0,
            ..egui::style::ScrollStyle::solid()
        };

        let v = &mut s.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.panel_fill = BG;
        v.window_fill = Color32::from_rgb(30, 33, 38);
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(radius::MEDIUM);
        v.menu_corner_radius = CornerRadius::same(radius::MEDIUM);
        v.extreme_bg_color = INSET;
        v.text_edit_bg_color = Some(INSET);
        v.faint_bg_color = ROW;
        v.code_bg_color = INSET;
        v.hyperlink_color = ACCENT;
        v.warn_fg_color = WARNING;
        v.error_fg_color = ERROR;
        v.selection.bg_fill = ACCENT_FILL;
        v.selection.stroke = Stroke::new(1.0, ACCENT);

        let r = CornerRadius::same(radius::SMALL);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = BG;
        w.noninteractive.weak_bg_fill = BG;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = r;
        w.inactive.bg_fill = RAISED;
        w.inactive.weak_bg_fill = RAISED;
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.corner_radius = r;
        w.hovered.bg_fill = HOVER;
        w.hovered.weak_bg_fill = HOVER;
        w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(78, 85, 97));
        w.hovered.fg_stroke = Stroke::new(1.5, TEXT_STRONG);
        w.hovered.corner_radius = r;
        w.active.bg_fill = PRESSED;
        w.active.weak_bg_fill = PRESSED;
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
        w.active.fg_stroke = Stroke::new(2.0, TEXT_STRONG);
        w.active.corner_radius = r;
        w.open.bg_fill = PRESSED;
        w.open.weak_bg_fill = RAISED;
        w.open.bg_stroke = Stroke::new(1.0, BORDER);
        w.open.fg_stroke = Stroke::new(1.0, TEXT_STRONG);
        w.open.corner_radius = r;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG's contrast ratio of two sRGB colours.
    fn contrast(a: Color32, b: Color32) -> f32 {
        fn lum(c: Color32) -> f32 {
            let ch = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
        }
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn text_reads_on_every_background_it_is_drawn_on() {
        for bg in [BG, ROW, INSET, RAISED] {
            assert!(contrast(TEXT_STRONG, bg) >= 7.0, "{bg:?}");
            assert!(contrast(TEXT, bg) >= 4.5, "{bg:?}");
            assert!(contrast(TEXT_WEAK, bg) >= 3.0, "{bg:?}");
        }
        // Quiet text is still easily read on the window itself.
        assert!(contrast(TEXT_WEAK, BG) >= 4.5);
        for c in [STANDBY, WARNING, ERROR, GO, ACCENT] {
            assert!(contrast(c, BG) >= 4.5, "{c:?}");
        }
        // The words on GO and STOP ALL.
        assert!(contrast(Color32::WHITE, STOP) >= 4.5);
        assert!(contrast(Color32::WHITE, GO) >= 3.0);
    }

    #[test]
    fn the_style_takes_the_tokens() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let s = ctx.global_style();
        assert_eq!(s.visuals.panel_fill, BG);
        assert_eq!(s.visuals.selection.bg_fill, ACCENT_FILL);
        assert_eq!(s.text_styles[&TextStyle::Body].size, size::BODY);
        assert_eq!(s.spacing.interact_size.y, BUTTON_H);
    }
}
