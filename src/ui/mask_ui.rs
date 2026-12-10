//! The inspector's *Blend and mask* section (Effects tab) for a cue with a
//! picture: the blend mode, a shape mask and a mask picture (a file, or
//! another cue as a track matte). The model is `show::masks`; how it is
//! drawn is `layer_mix`.

use super::*;
use crate::show::{BlendMode, MaskChannel, MaskFrom, MaskKind, MaskPicture, MaskShape};

/// The section's heading.
pub(super) const HEADING: &str = "Blend and mask";

/// Said of a mask a newer NewQ wrote that this one can't read.
pub(super) const NEWER_WORDS: &str = "This cue has a mask from a newer NewQ that this one can't \
     show: it is kept as it was. Setting a mask here replaces it.";

/// The track matte's cue before one is picked.
pub(super) const CHOOSE: &str = "Choose a cue…";

/// What a track matte does, said where one is chosen.
pub(super) const MATTE_WORDS: &str = "The chosen cue's picture, where it is on the display, \
     masks this one, and isn't shown itself while it does. It must play on the same display; \
     until it does (or once it stops), nothing of this cue shows (all of it, inverted).";

/// What a mask file does, said where one is chosen.
pub(super) const FILE_WORDS: &str = "A still picture (PNG or JPEG) stretched over the cue's \
     picture: white shows the cue, black hides it (or its alpha, if chosen). It travels to the \
     other computers of a show network, and the Media manager finds and copies it, as any cue's \
     file. Until it is read, nothing of the cue shows.";

/// Where a mask picture comes from, as offered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Comes {
    None,
    File,
    Cue,
    /// A newer NewQ's, kept.
    Other,
}

impl Comes {
    fn of(p: Option<&MaskPicture>) -> Comes {
        match p.map(|p| &p.from) {
            None => Comes::None,
            Some(MaskFrom::File(_)) => Comes::File,
            Some(MaskFrom::Cue(_)) => Comes::Cue,
            Some(MaskFrom::Other(_)) => Comes::Other,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Comes::None => "None",
            Comes::File => "A picture file",
            Comes::Cue => "Another cue (track matte)",
            Comes::Other => "A newer NewQ's (no mask here)",
        }
    }
}

/// The section. `pictures` are the other cues with a picture (a track
/// matte's choices); a template (`template`) offers no track matte (it
/// names a cue: each cue's own).
pub(super) fn section(
    ui: &mut Ui,
    cue_id: CueId,
    m: &mut MediaCue,
    pictures: &[(CueId, String)],
    template: bool,
    actions: &mut Vec<Action>,
) {
    inspector::section(ui, HEADING, |ui| {
        if m.mask.unread.is_some() {
            ui.label(RichText::new(NEWER_WORDS).color(theme::WARNING).small());
        }
        egui::Grid::new(("blend_and_mask", cue_id.0))
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label("Blend mode");
                egui::ComboBox::from_id_salt(("blend_mode", cue_id.0))
                    .selected_text(m.blend.label())
                    .show_ui(ui, |ui| {
                        for mode in BlendMode::ALL {
                            ui.selectable_value(&mut m.blend, mode, mode.label())
                                .on_hover_text(mode.words());
                        }
                    })
                    .response
                    .on_hover_text(m.blend.words());
                ui.end_row();
            });
        if !m.blend.is_normal() {
            ui.label(RichText::new(m.blend.words()).weak().small());
        }
        shape_rows(ui, cue_id, &mut m.mask.shape);
        picture_rows(ui, cue_id, &mut m.mask.picture, pictures, template, actions);
    });
}

/// The shape mask: on or off, its shape, place, size, soft edge and invert.
fn shape_rows(ui: &mut Ui, cue_id: CueId, shape: &mut Option<MaskShape>) {
    let mut on = shape.is_some();
    if ui
        .checkbox(&mut on, "Shape mask")
        .on_hover_text(
            "A rectangle or ellipse the picture shows through, in the picture's own frame: \
             it moves, scales, turns and crops with the picture. Drag its handles on the \
             preview, or set it here.",
        )
        .changed()
    {
        *shape = on.then(MaskShape::default);
    }
    let Some(s) = shape else {
        return;
    };
    egui::Grid::new(("shape_mask", cue_id.0))
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Shape");
            ui.horizontal(|ui| {
                for kind in MaskKind::ALL {
                    ui.selectable_value(&mut s.kind, kind, kind.label());
                }
                if let MaskKind::Other(_) = s.kind {
                    ui.label(RichText::new(s.kind.label()).weak());
                }
            });
            ui.end_row();
            ui.label("Middle");
            ui.horizontal(|ui| {
                percent(ui, &mut s.x, 0.2)
                    .on_hover_text("Across from the picture's middle, as a share of its width");
                percent(ui, &mut s.y, 0.2)
                    .on_hover_text("Down from the picture's middle, as a share of its height");
            });
            ui.end_row();
            ui.label("Size");
            ui.horizontal(|ui| {
                percent(ui, &mut s.width, 0.2).on_hover_text("As a share of the picture's width");
                percent(ui, &mut s.height, 0.2).on_hover_text("As a share of the picture's height");
            });
            ui.end_row();
            ui.label("Soft edge");
            percent(ui, &mut s.feather, 0.2).on_hover_text(
                "How wide the edge fades, as a share of the picture's shorter side: half \
                 inside the shape, half outside",
            );
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut s.invert, "Invert (show outside the shape)");
            ui.end_row();
        });
    // Kept to what the compositor draws (`MaskShape::safe`).
    let [x, y, w, h, f] = s.safe();
    (s.x, s.y, s.width, s.height, s.feather) = (x, y, w, h, f);
}

/// The mask picture: none, a file, or another cue; what of it masks; invert.
fn picture_rows(
    ui: &mut Ui,
    cue_id: CueId,
    picture: &mut Option<MaskPicture>,
    pictures: &[(CueId, String)],
    template: bool,
    actions: &mut Vec<Action>,
) {
    // "Another cue" chosen but no cue yet: none is taken until one is
    // picked (kept in egui's memory: nothing is written to the show).
    let choosing_id = egui::Id::new(("matte_choosing", cue_id.0));
    let choosing =
        picture.is_none() && ui.data(|d| d.get_temp::<bool>(choosing_id).unwrap_or(false));
    let was = if choosing {
        Comes::Cue
    } else {
        Comes::of(picture.as_ref())
    };
    let mut from = was;
    egui::Grid::new(("mask_picture", cue_id.0))
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Mask picture");
            egui::ComboBox::from_id_salt(("mask_from", cue_id.0))
                .selected_text(from.label())
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut from, Comes::None, Comes::None.label());
                    ui.selectable_value(&mut from, Comes::File, Comes::File.label())
                        .on_hover_text(FILE_WORDS);
                    if !template {
                        ui.selectable_value(&mut from, Comes::Cue, Comes::Cue.label())
                            .on_hover_text(MATTE_WORDS);
                    }
                });
            ui.end_row();
            if from != was {
                *picture = match from {
                    Comes::None | Comes::Other | Comes::Cue => None,
                    Comes::File => Some(MaskPicture::file(PathBuf::new())),
                };
                ui.data_mut(|d| d.insert_temp(choosing_id, from == Comes::Cue));
                if from == Comes::File {
                    actions.push(Action::AskFile(DialogFor::MaskFile(cue_id)));
                }
            }
            if from == Comes::Cue && picture.is_none() {
                ui.label("Cue");
                let mut chosen = None;
                egui::ComboBox::from_id_salt(("matte_cue", cue_id.0))
                    .selected_text(CHOOSE)
                    .show_ui(ui, |ui| {
                        for (c, label) in pictures {
                            if ui.selectable_label(false, label).clicked() {
                                chosen = Some(*c);
                            }
                        }
                    });
                if let Some(c) = chosen {
                    *picture = Some(MaskPicture::cue(c));
                    ui.data_mut(|d| d.insert_temp(choosing_id, false));
                }
                ui.end_row();
            }
            let Some(p) = picture.as_mut() else {
                return;
            };
            match &mut p.from {
                MaskFrom::File(f) => {
                    ui.label("File");
                    ui.horizontal(|ui| {
                        let name = f
                            .file_name()
                            .map_or("(none chosen)".into(), |n| n.to_string_lossy().into_owned());
                        ui.add(egui::Label::new(name).truncate())
                            .on_hover_text(f.display().to_string());
                        if ui.button("Choose…").clicked() {
                            actions.push(Action::AskFile(DialogFor::MaskFile(cue_id)));
                        }
                    });
                    ui.end_row();
                }
                MaskFrom::Cue(id) => {
                    ui.label("Cue");
                    let shown = pictures
                        .iter()
                        .find(|(c, _)| c == id)
                        .map_or("(a cue not in the show)".to_string(), |(_, l)| l.clone());
                    egui::ComboBox::from_id_salt(("matte_cue", cue_id.0))
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for (c, label) in pictures {
                                ui.selectable_value(id, *c, label);
                            }
                        })
                        .response
                        .on_hover_text(MATTE_WORDS);
                    ui.end_row();
                }
                MaskFrom::Other(_) => {}
            }
            ui.label("Masks by");
            ui.horizontal(|ui| {
                for c in MaskChannel::ALL {
                    ui.selectable_value(&mut p.channel, c, c.label());
                }
            });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut p.invert, "Invert");
            ui.end_row();
        });
    if from == Comes::Cue && pictures.is_empty() {
        ui.label(
            RichText::new("No other cue with a picture to take as a track matte.")
                .weak()
                .small(),
        );
    }
    if from == Comes::Cue {
        ui.label(RichText::new(MATTE_WORDS).weak().small());
    }
}

#[cfg(test)]
#[path = "mask_ui_tests.rs"]
mod tests;
