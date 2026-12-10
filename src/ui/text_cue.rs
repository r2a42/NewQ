//! A text cue's pages: on Basics what it says (what makes the words, a
//! toolbar of B, I, colour and size over the text box that styles the
//! characters selected in it, the box drawing them so), and on Style how it
//! looks (the font, from this computer or a font file added to the show,
//! size, colour, shadow, outline, spacing, box, alignment). A font this
//! computer can't draw with is said here and in the status bar
//! (`font_trouble`, `font_chip`); the cue is then drawn in NewQ's own font.

use super::inspector::section;
use super::{Action, DialogFor, StatusChip, source_inspector, theme};
use crate::fonts::{self, Looked, Style};
use crate::show::text_style::{self as ts, SpanStyle};
use crate::show::{CueId, CueKind, CueType, Show, TextAlign, TextCue, TextVAlign};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Ui};
use std::path::PathBuf;

/// The id of a text cue's text box (its selection is read from egui's state
/// for it, so the toolbar can style it after the box has lost the focus).
fn words_id(cue_id: CueId) -> egui::Id {
    egui::Id::new(("text_words", cue_id.0))
}

/// What a text cue says: Basics.
pub(super) fn words(ui: &mut Ui, cue_id: CueId, t: &mut TextCue) {
    source_inspector(ui, t);
    let id = words_id(cue_id);
    let live = t.source.is_live();
    if live && !t.spans.is_empty() {
        t.spans.clear();
    }
    // Where the toolbar and the box are: a click anywhere else on this
    // page lets the selection go (`note_selection`).
    let top = ui.cursor().min;
    if !live {
        toolbar(ui, id, t);
    }
    let before = t.text.clone();
    let spans = t.spans.clone();
    let (bold, italic, size) = (t.bold, t.italic, t.size);
    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap: f32| {
        let mut job = styled_job(ui, text.as_str(), &spans, (bold, italic, size));
        job.wrap.max_width = wrap;
        ui.painter().layout_job(job)
    };
    let mut edit = egui::TextEdit::multiline(&mut t.text)
        .id(id)
        .desired_rows(if live { 1 } else { 3 })
        .desired_width(f32::INFINITY)
        .hint_text(if live {
            "Words around the time, with {time} where it goes"
        } else {
            "Text to show"
        });
    if !live {
        edit = edit.layouter(&mut layouter);
    }
    let r = ui.add(edit);
    if let Some(sel) =
        ui.data_mut(|d| d.remove_temp::<Option<std::ops::Range<usize>>>(id.with("reselect")))
    {
        reselect(ui, id, sel);
    }
    let keep = egui::Rect::from_min_max(top, r.rect.max);
    note_selection(ui, id, r.has_focus(), keep);
    if r.changed() {
        let cursor = egui::text_edit::TextEditState::load(ui.ctx(), id)
            .and_then(|s| s.cursor.char_range())
            .map(|c| c.primary.index.0);
        ts::follow_edit(&mut t.spans, &before, &t.text, cursor);
    }
    if live {
        ui.label(
            RichText::new("A clock or timer is drawn all in the cue's own style (Style).").weak(),
        );
    }
    if let Some(why) = font_trouble(t) {
        super::settings::warning(ui, &why);
    }
}

/// The text box's words drawn with their spans: bold strong, italic slanted,
/// each in its colour and (within reason) its size.
fn styled_job(
    ui: &Ui,
    text: &str,
    spans: &[crate::show::TextSpan],
    (bold, italic, _size): (bool, bool, f32),
) -> LayoutJob {
    let body = egui::TextStyle::Body.resolve(ui.style());
    let plain = ui.visuals().text_color();
    let strong = ui.visuals().strong_text_color();
    let n = text.chars().count();
    let chars = ts::per_char(spans, n);
    let mut job = LayoutJob::default();
    let mut start = 0;
    let bytes: Vec<usize> = text
        .char_indices()
        .map(|(b, _)| b)
        .chain([text.len()])
        .collect();
    while start < n {
        let style = chars[start];
        let mut end = start + 1;
        while end < n && chars[end] == style {
            end += 1;
        }
        let is_bold = style.bold.unwrap_or(bold);
        let scale = ts::span_scale(style.size).clamp(0.7, 1.8);
        let color = match style.color {
            Some([r, g, b, _]) => Color32::from_rgb(r, g, b),
            None if is_bold => strong,
            None => plain,
        };
        job.append(
            &text[bytes[start]..bytes[end]],
            0.0,
            TextFormat {
                font_id: FontId::new(body.size * scale, body.family.clone()),
                color,
                italics: style.italic.unwrap_or(italic),
                underline: if is_bold {
                    egui::Stroke::new(1.5, color)
                } else {
                    egui::Stroke::NONE
                },
                ..TextFormat::default()
            },
        );
        start = end;
    }
    if n == 0 {
        job.append(
            "",
            0.0,
            TextFormat {
                font_id: body,
                color: plain,
                ..TextFormat::default()
            },
        );
    }
    job
}

/// Where the selection of the text box `id` is kept: egui drops a box's
/// selection as soon as it loses the focus (to a click on the toolbar), so
/// it is noted each frame the box has the focus (`note_selection`).
fn kept_id(id: egui::Id) -> egui::Id {
    id.with("kept_selection")
}

/// The characters selected in the text box `id` as egui has them now.
fn selection_now(ui: &Ui, id: egui::Id) -> Option<std::ops::Range<usize>> {
    let r = egui::text_edit::TextEditState::load(ui.ctx(), id)?
        .cursor
        .char_range()?
        .as_sorted_char_range();
    let r = r.start.0..r.end.0;
    (!r.is_empty()).then_some(r)
}

/// Keep the box's selection while it has the focus, and let it go on a
/// click on this page outside the toolbar and the box (`keep`). (A click in
/// the colour picker, a window of its own, keeps it.)
fn note_selection(ui: &Ui, id: egui::Id, focused: bool, keep: egui::Rect) {
    if !focused {
        let pressed = ui.input(|i| {
            (i.pointer.any_pressed() || i.pointer.any_click()).then(|| i.pointer.interact_pos())
        });
        let elsewhere = pressed
            .flatten()
            .is_some_and(|p| !keep.contains(p) && ui.ctx().layer_id_at(p) == Some(ui.layer_id()));
        if elsewhere {
            ui.data_mut(|d| d.remove::<Option<std::ops::Range<usize>>>(kept_id(id)));
        }
    }
    if focused {
        let now = selection_now(ui, id);
        let was = ui.data(|d| d.get_temp::<Option<std::ops::Range<usize>>>(kept_id(id)));
        if was.as_ref() != Some(&now) {
            ui.data_mut(|d| d.insert_temp(kept_id(id), now));
            // (The toolbar above was drawn with the last one: again.)
            ui.ctx().request_repaint();
        }
    }
}

/// The characters last selected in the text box `id`, within a text of
/// `len` characters. None: nothing selected.
fn selected(ui: &Ui, id: egui::Id, len: usize) -> Option<std::ops::Range<usize>> {
    // While the box has the focus, its selection as it is (the box is drawn
    // after the toolbar, and a frame may not follow the last drag).
    let r = if ui.memory(|m| m.has_focus(id)) {
        selection_now(ui, id)
    } else {
        ui.data(|d| d.get_temp::<Option<std::ops::Range<usize>>>(kept_id(id)))
            .flatten()
    }?;
    let r = r.start.min(len)..r.end.min(len);
    (!r.is_empty()).then_some(r)
}

/// Give the box the focus back with `sel` selected again (after a button).
fn reselect(ui: &Ui, id: egui::Id, sel: Option<std::ops::Range<usize>>) {
    if let Some(r) = sel {
        let mut s = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        s.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(r.start),
            egui::text::CCursor::new(r.end),
        )));
        s.store(ui.ctx(), id);
    }
    ui.memory_mut(|m| m.request_focus(id));
}

/// B, I, colour and size for the characters selected in the text box below
/// (with none selected, B, I and colour are the whole text's).
fn toolbar(ui: &mut Ui, id: egui::Id, t: &mut TextCue) {
    let len = t.text.chars().count();
    let sel = selected(ui, id, len);
    let chars = ts::per_char(&t.spans, len);
    let range = sel.clone().unwrap_or(0..len);
    let picked = &chars[range.clone()];
    let all = |f: &dyn Fn(&SpanStyle) -> bool| !picked.is_empty() && picked.iter().all(f);
    let is_bold = all(&|s| s.bold.unwrap_or(t.bold));
    let is_italic = all(&|s| s.italic.unwrap_or(t.italic));
    let color = picked.first().and_then(|s| s.color).unwrap_or(t.color);
    let scale = picked.first().map_or(1.0, |s| ts::span_scale(s.size));
    let mut refocus = false;
    ui.horizontal(|ui| {
        let b = ui
            .selectable_label(is_bold, RichText::new(" B ").strong())
            .on_hover_text("Bold: the letters selected, or all of them with none selected");
        if b.clicked() {
            let base = t.bold;
            match &sel {
                Some(r) => ts::restyle(&mut t.spans, len, r.clone(), |s| {
                    s.bold = (!is_bold != base).then_some(!is_bold);
                }),
                None => {
                    t.bold = !is_bold;
                    ts::restyle(&mut t.spans, len, 0..len, |s| s.bold = None);
                }
            }
            refocus = true;
        }
        let i = ui
            .selectable_label(is_italic, RichText::new(" I ").italics())
            .on_hover_text("Italic: the letters selected, or all of them with none selected");
        if i.clicked() {
            let base = t.italic;
            match &sel {
                Some(r) => ts::restyle(&mut t.spans, len, r.clone(), |s| {
                    s.italic = (!is_italic != base).then_some(!is_italic);
                }),
                None => {
                    t.italic = !is_italic;
                    ts::restyle(&mut t.spans, len, 0..len, |s| s.italic = None);
                }
            }
            refocus = true;
        }
        let [r, g, b, a] = color;
        let mut c = Color32::from_rgba_unmultiplied(r, g, b, a);
        let picker = ui.color_edit_button_srgba(&mut c);
        picker
            .clone()
            .on_hover_text("Colour of the letters selected, or of all of them");
        if picker.changed() {
            let new = c.to_srgba_unmultiplied();
            let base = t.color;
            match &sel {
                Some(r) => ts::restyle(&mut t.spans, len, r.clone(), |s| {
                    s.color = (new != base).then_some(new);
                }),
                None => {
                    t.color = new;
                    ts::restyle(&mut t.spans, len, 0..len, |s| s.color = None);
                }
            }
        }
        ui.add_enabled_ui(sel.is_some(), |ui| {
            let mut pct = scale * 100.0;
            let r = ui
                .add(
                    egui::DragValue::new(&mut pct)
                        .speed(1.0)
                        .range(ts::SPAN_SIZE.0 * 100.0..=ts::SPAN_SIZE.1 * 100.0)
                        .suffix("% size"),
                )
                .on_hover_text("The size of the letters selected, against the cue's own size")
                .on_disabled_hover_text(
                    "Select some letters to make them bigger or smaller (the cue's own size \
                     is on Style)",
                );
            if r.changed()
                && let Some(range) = &sel
            {
                let x = pct / 100.0;
                ts::restyle(&mut t.spans, len, range.clone(), |s| {
                    s.size = ((x - 1.0).abs() > 1e-3).then_some(x);
                });
            }
        });
        let plain = ui
            .add_enabled(!t.spans.is_empty(), egui::Button::new("Plain"))
            .on_hover_text("Take the styles off the letters selected (all of them with none)");
        if plain.clicked() {
            ts::restyle(&mut t.spans, len, range.clone(), |s| {
                *s = SpanStyle::default()
            });
            refocus = true;
        }
    });
    let hint = match &sel {
        Some(r) => format!(
            "{} letter{} selected: the buttons style them.",
            r.len(),
            if r.len() == 1 { "" } else { "s" }
        ),
        None => "Select words in the box to style them; with none selected the buttons \
                 style all of it."
            .into(),
    };
    ui.label(RichText::new(hint).weak().small());
    if refocus {
        // (Once the box is drawn: it lets the focus go on this click.)
        ui.data_mut(|d| d.insert_temp(id.with("reselect"), sel));
    }
}

/// Why this computer draws the cue in NewQ's own font, if it does: a font
/// file it can't read, or a family it hasn't.
pub(super) fn font_trouble(t: &TextCue) -> Option<String> {
    let file = &t.media.file;
    if !file.as_os_str().is_empty() {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return match fonts::look_at_file(file) {
            Looked::Reading => None,
            Looked::Unreadable => Some(format!(
                "⚠ The font file {name} can't be read on this computer (missing, still on \
                 its way, or not a font): NewQ's own font is used in its place."
            )),
            Looked::Read(lib) => (!t.font.family.is_empty() && !lib.has_family(&t.font.family))
                .then(|| {
                    format!(
                        "⚠ The font file {name} has no \"{}\": NewQ's own font is used in its \
                         place.",
                        t.font.family
                    )
                }),
        };
    }
    fonts::missing_family(&t.font).map(|f| {
        format!(
            "⚠ \"{f}\" isn't installed on this computer: NewQ's own font is used in its \
             place. Install it here, or add its font file (Style ▸ Font file) so it travels with the show."
        )
    })
}

/// The status bar's word on text cues whose font family this computer
/// hasn't (a missing font file is missing media, said as such).
pub(super) fn font_chip(show: &Show) -> Option<StatusChip> {
    let mut gone: Vec<(&str, &str)> = show
        .cues
        .iter()
        .filter_map(|c| match &c.kind {
            CueKind::Text(t) if t.media.file.as_os_str().is_empty() => {
                fonts::missing_family(&t.font).map(|f| (f, c.number.as_str()))
            }
            _ => None,
        })
        .collect();
    if gone.is_empty() {
        return None;
    }
    gone.sort();
    let mut families: Vec<&str> = gone.iter().map(|g| g.0).collect();
    families.dedup();
    let cues: Vec<&str> = gone.iter().map(|g| g.1).filter(|n| !n.is_empty()).collect();
    let names = families
        .iter()
        .map(|f| format!("\"{f}\""))
        .collect::<Vec<_>>()
        .join(", ");
    Some(
        StatusChip::new(
            theme::Level::Warning,
            "⚠",
            format!(
                "{} not on this computer",
                if families.len() == 1 {
                    format!("Font {names}")
                } else {
                    format!("{} fonts", families.len())
                }
            ),
            format!(
                "Text cue{} {} use{} {names}, which this computer hasn't: {} drawn in NewQ's \
                 own font instead. Install the font here, or add its font file to the cue \
                 (Style ▸ Font file) so it travels with the show.",
                if cues.len() == 1 { "" } else { "s" },
                cues.join(", "),
                if cues.len() == 1 { "s" } else { "" },
                if cues.len() == 1 { "it is" } else { "they are" },
            ),
        )
        .noted("font_missing"),
    )
}

/// The families the font combo offers: the font file's when the cue has one,
/// else this computer's. None while they are being found.
enum Offer {
    Looking,
    System(&'static fonts::Library),
    File(std::sync::Arc<fonts::Library>),
    Unreadable,
}

impl Offer {
    fn families(&self) -> &[fonts::Family] {
        match self {
            Offer::System(lib) => lib.families(),
            Offer::File(lib) => lib.families(),
            Offer::Looking | Offer::Unreadable => &[],
        }
    }
}

fn offer(t: &TextCue) -> Offer {
    if !t.media.file.as_os_str().is_empty() {
        return match fonts::look_at_file(&t.media.file) {
            Looked::Reading => Offer::Looking,
            Looked::Read(lib) => Offer::File(lib),
            Looked::Unreadable => Offer::Unreadable,
        };
    }
    match fonts::system_if_ready() {
        Some(lib) => Offer::System(lib),
        None => Offer::Looking,
    }
}

/// How a text cue looks: Style.
pub(super) fn style(
    ui: &mut Ui,
    cue_id: CueId,
    t: &mut TextCue,
    template: bool,
    actions: &mut Vec<Action>,
) {
    if ui.available_width() >= super::inspector::SIDE_BY_SIDE {
        ui.columns(2, |cols| {
            section(&mut cols[0], "Font", |ui| {
                font_rows(ui, cue_id, t, template, actions)
            });
            section(&mut cols[0], "Outline and box", |ui| outline_rows(ui, t));
            section(&mut cols[1], "Letters", |ui| letter_rows(ui, t));
        });
    } else {
        section(ui, "Font", |ui| font_rows(ui, cue_id, t, template, actions));
        section(ui, "Letters", |ui| letter_rows(ui, t));
        section(ui, "Outline and box", |ui| outline_rows(ui, t));
    }
}

fn font_rows(
    ui: &mut Ui,
    cue_id: CueId,
    t: &mut TextCue,
    template: bool,
    actions: &mut Vec<Action>,
) {
    let has_file = !t.media.file.as_os_str().is_empty();
    let offered = offer(t);
    let families = offered.families();
    egui::Grid::new("text_font")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Family");
            let own = if has_file {
                "The file's font"
            } else {
                fonts::OWN_FONT
            };
            let shown = if t.font.family.is_empty() {
                match families.first() {
                    Some(f) if has_file => format!("{} (the file's)", f.name),
                    _ => own.to_string(),
                }
            } else {
                t.font.family.clone()
            };
            egui::ComboBox::from_id_salt("text_font_family")
                .selected_text(shown)
                .width(220.0)
                .height(420.0)
                .show_ui(ui, |ui| {
                    let fid = egui::Id::new("text_font_search");
                    let mut q: String = ui.data(|d| d.get_temp(fid)).unwrap_or_default();
                    if families.len() > 10 {
                        ui.add(egui::TextEdit::singleline(&mut q).hint_text("Search…"));
                        ui.data_mut(|d| d.insert_temp(fid, q.clone()));
                    }
                    if ui.selectable_label(t.font.family.is_empty(), own).clicked() {
                        t.font.family.clear();
                    }
                    let q = q.to_lowercase();
                    for f in families
                        .iter()
                        .filter(|f| q.is_empty() || f.name.to_lowercase().contains(&q))
                    {
                        if ui
                            .selectable_label(t.font.family == f.name, &f.name)
                            .clicked()
                        {
                            t.font.family = f.name.clone();
                            t.font.weight = nearest(&f.styles, t.font.weight()).weight;
                        }
                    }
                    match &offered {
                        Offer::Looking => {
                            ui.label(RichText::new("Looking for the fonts…").weak());
                        }
                        Offer::Unreadable => {
                            ui.label(RichText::new("The font file can't be read").weak());
                        }
                        Offer::System(_) | Offer::File(_) => {}
                    }
                });
            ui.end_row();

            ui.label("Style");
            let styles: Vec<Style> = match families
                .iter()
                .find(|f| f.name == t.font.family)
                .or_else(|| {
                    families
                        .first()
                        .filter(|_| has_file && t.font.family.is_empty())
                }) {
                Some(f) => f.styles.clone(),
                // NewQ's own font: its bold and italic are made up.
                None => vec![
                    fonts::PLAIN,
                    Style {
                        weight: ts::BOLD,
                        italic: false,
                    },
                    Style {
                        weight: ts::REGULAR,
                        italic: true,
                    },
                    Style {
                        weight: ts::BOLD,
                        italic: true,
                    },
                ],
            };
            let now = Style {
                weight: t.font.weight(),
                italic: t.italic,
            };
            egui::ComboBox::from_id_salt("text_font_style")
                .selected_text(now.label())
                .width(220.0)
                .show_ui(ui, |ui| {
                    for s in styles {
                        if ui.selectable_label(s == now, s.label()).clicked() {
                            t.font.weight = s.weight;
                            t.italic = s.italic;
                        }
                    }
                });
            ui.end_row();

            ui.label("Font file");
            ui.horizontal(|ui| {
                let name = t
                    .media
                    .file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "(none)".into());
                ui.label(RichText::new(name).strong())
                    .on_hover_text(t.media.file.display().to_string());
                if !template {
                    let words = if has_file {
                        "Change…"
                    } else {
                        "Add a font file…"
                    };
                    if ui
                        .button(words)
                        .on_hover_text(
                            "A .ttf, .otf or .ttc file: it is part of the show's media, so it \
                             travels to display computers and is collected with the show",
                        )
                        .clicked()
                    {
                        actions.push(Action::AskFile(DialogFor::BrowseFile(
                            cue_id,
                            CueType::Text,
                        )));
                    }
                }
                if has_file
                    && ui
                        .button("Remove")
                        .on_hover_text("Use a font installed on the computer instead")
                        .clicked()
                {
                    t.media.file = PathBuf::new();
                    t.font.family.clear();
                }
            });
            ui.end_row();
        });
    if let Some(why) = font_trouble(t) {
        super::settings::warning(ui, &why);
    } else if !has_file && !t.font.family.is_empty() {
        ui.label(
            RichText::new(
                "Installed on this computer: each computer that shows this cue needs it too, \
                 or add its font file so it travels with the show.",
            )
            .weak()
            .small(),
        );
    }
}

/// The style of `styles` nearest `weight` (upright first).
fn nearest(styles: &[Style], weight: u16) -> Style {
    styles
        .iter()
        .copied()
        .min_by_key(|s| (s.italic, s.weight.abs_diff(weight)))
        .unwrap_or(fonts::PLAIN)
}

/// Size, colour, bold and italic, alignment, wrap and spacing.
fn letter_rows(ui: &mut Ui, t: &mut TextCue) {
    egui::Grid::new("text_style")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Size");
            let mut pct = t.size * 100.0;
            if ui
                .add(
                    egui::DragValue::new(&mut pct)
                        .speed(0.1)
                        .range(0.5..=100.0)
                        .suffix("% of height"),
                )
                .changed()
            {
                t.size = pct / 100.0;
            }
            ui.end_row();
            ui.label("Colour");
            ui.horizontal(|ui| {
                let [r, g, b, a] = t.color;
                let mut c = Color32::from_rgba_unmultiplied(r, g, b, a);
                if ui.color_edit_button_srgba(&mut c).changed() {
                    t.color = c.to_srgba_unmultiplied();
                }
                ui.checkbox(&mut t.shadow, "Shadow")
                    .on_hover_text("A dark shadow behind the letters, so they read over video");
                ui.checkbox(&mut t.bold, "Bold");
                ui.checkbox(&mut t.italic, "Italic");
            });
            ui.end_row();
            ui.label("Align");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("text_align")
                    .selected_text(t.align.label())
                    .show_ui(ui, |ui| {
                        for a in TextAlign::ALL {
                            ui.selectable_value(&mut t.align, a, a.label());
                        }
                    });
                egui::ComboBox::from_id_salt("text_valign")
                    .selected_text(t.valign.label())
                    .show_ui(ui, |ui| {
                        for a in TextVAlign::ALL {
                            ui.selectable_value(&mut t.valign, a, a.label());
                        }
                    });
            });
            ui.end_row();
            ui.label("Wrap at");
            let mut w = t.width * 100.0;
            if ui
                .add(
                    egui::DragValue::new(&mut w)
                        .speed(0.5)
                        .range(5.0..=100.0)
                        .suffix("% of width"),
                )
                .changed()
            {
                t.width = w / 100.0;
            }
            ui.end_row();
            ui.label("Letter spacing");
            let mut ls = ts::sane(t.letter_spacing, 0.0, -1.0, 10.0) * 100.0;
            if ui
                .add(
                    egui::DragValue::new(&mut ls)
                        .speed(0.5)
                        .range(ts::LETTER_SPACING.0 * 100.0..=ts::LETTER_SPACING.1 * 100.0)
                        .suffix("% of size"),
                )
                .on_hover_text("Room added between the letters (less than 0 draws them closer)")
                .changed()
            {
                t.letter_spacing = ls / 100.0;
            }
            ui.end_row();
            ui.label("Line spacing");
            let mut sp = ts::sane(t.line_spacing, 1.0, 0.0, 10.0);
            if ui
                .add(
                    egui::DragValue::new(&mut sp)
                        .speed(0.01)
                        .range(ts::LINE_SPACING.0..=ts::LINE_SPACING.1)
                        .max_decimals(2)
                        .suffix("×"),
                )
                .on_hover_text("The gap from one line to the next, as a multiple of the font's own")
                .changed()
            {
                t.line_spacing = sp;
            }
            ui.end_row();
        });
}

/// The outline round the letters and the box behind them.
fn outline_rows(ui: &mut Ui, t: &mut TextCue) {
    egui::Grid::new("text_outline")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Outline");
            ui.horizontal(|ui| {
                let mut on = t.outline.is_some();
                if ui.checkbox(&mut on, "").changed() {
                    t.outline = on.then(ts::TextOutline::default);
                }
                if let Some(o) = &mut t.outline {
                    let [r, g, b, a] = o.color;
                    let mut c = Color32::from_rgba_unmultiplied(r, g, b, a);
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        o.color = c.to_srgba_unmultiplied();
                    }
                    let mut w = ts::sane(o.width, 0.06, 0.0, ts::OUTLINE_MOST) * 100.0;
                    if ui
                        .add(
                            egui::DragValue::new(&mut w)
                                .speed(0.2)
                                .range(0.0..=ts::OUTLINE_MOST * 100.0)
                                .suffix("% of size"),
                        )
                        .on_hover_text("How thick the line round the letters is")
                        .changed()
                    {
                        o.width = w / 100.0;
                    }
                }
            });
            ui.end_row();
            ui.label("Box");
            ui.horizontal(|ui| {
                let mut on = t.background.is_some();
                if ui.checkbox(&mut on, "").changed() {
                    t.background = on.then(ts::TextBox::default);
                }
                if let Some(b) = &mut t.background {
                    let [r, g, bl, a] = b.color;
                    let mut c = Color32::from_rgba_unmultiplied(r, g, bl, a);
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        b.color = c.to_srgba_unmultiplied();
                    }
                    let mut p = ts::sane(b.padding, 0.3, 0.0, ts::PADDING_MOST) * 100.0;
                    if ui
                        .add(
                            egui::DragValue::new(&mut p)
                                .speed(0.5)
                                .range(0.0..=ts::PADDING_MOST * 100.0)
                                .suffix("% of size"),
                        )
                        .on_hover_text("Room round the words inside the box")
                        .changed()
                    {
                        b.padding = p / 100.0;
                    }
                }
            });
            ui.end_row();
        });
    ui.label(
        RichText::new(
            "A box filled behind the words (its colour's opacity lets the picture through), \
             so they read over anything.",
        )
        .weak()
        .small(),
    );
}

#[cfg(test)]
#[path = "text_cue_tests.rs"]
mod tests;
