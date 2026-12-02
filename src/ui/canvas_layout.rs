//! A canvas's *Laid out* row on Settings ▸ Displays (0.29,
//! `.claude/notes/model-screens-plan.md` section 1, `stage3d::layout`):
//! each screen its part, seen from a seat, or straight across; the seat's
//! numbers, *From viewpoint ▸* (a copy of a saved viewpoint's eye, aim and
//! field of view), and the words: right from one seat only.

use super::stage_edit::note;
use crate::show::OutputConfig;
use crate::stage3d::Viewpoint;
use crate::stage3d::layout::CanvasLayout;
use egui::{RichText, Ui};

/// The row's label.
pub const LAID_OUT: &str = "Laid out";
pub const EACH_ITS_PART: &str = "Each screen its part";
pub const FROM_SEAT: &str = "Seen from a seat";
pub const ACROSS: &str = "Straight across";
pub const FROM_VIEWPOINT: &str = "From viewpoint";

/// Said under a canvas laid out from a seat.
pub const ONE_SEAT_WORDS: &str = "Thrown from one point onto every screen that shows this canvas, \
     so the picture runs on unbroken across them all, whatever their depth and angle. It looks \
     right from that seat only: from anywhere else it breaks where screens at different depths \
     meet. A screen outside the throw, or behind the seat, is black. Each screen's own part of \
     the picture is set aside meanwhile.";

/// Said under a canvas laid out straight across.
pub const ACROSS_WORDS: &str = "Thrown in parallel, the width given, onto every screen that \
     shows this canvas: a wash that doesn't grow with distance, as across a floor or a cyc. It \
     runs on unbroken only seen along that direction. A screen outside it, or behind where it is \
     thrown from, is black. Each screen's own part of the picture is set aside meanwhile.";

/// Said under a canvas each screen its part.
pub fn each_words() -> String {
    format!(
        "Each screen shows its own part of the picture (on its row, {}).",
        crate::ui::settings::STAGE_SCREENS.path()
    )
}

/// Said under a layout a later NewQ wrote.
pub const LATER_WORDS: &str = "Laid out in a way a later NewQ knows: kept as it is, and drawn \
     here as each screen its part.";

/// Where a new seat starts: the first saved viewpoint's, else 10 m back at
/// eye height looking up the stage.
fn first_seat(viewpoints: &[Viewpoint]) -> ([f32; 3], [f32; 3], f32) {
    viewpoints
        .first()
        .map_or(([0.0, 1.5, 10.0], [0.0, 1.5, 0.0], 40.0), |v| {
            (v.eye, v.target, v.fov_deg)
        })
}

/// The *Laid out* rows of canvas `d` (only a canvas is laid out). The
/// edits are to the show directly, as the page's others are.
pub fn rows(ui: &mut Ui, d: &mut OutputConfig, viewpoints: &[Viewpoint]) {
    let name = d.name.clone();
    let menu = format!("Displays ▸ {name} ▸ {LAID_OUT}");
    let current = match d.layout {
        CanvasLayout::EachItsPart => EACH_ITS_PART,
        CanvasLayout::FromSeat { .. } => FROM_SEAT,
        CanvasLayout::Across { .. } => ACROSS,
        CanvasLayout::Other(_) => "Another NewQ's",
    };
    ui.horizontal(|ui| {
        ui.label(LAID_OUT);
        let r = egui::ComboBox::from_id_salt(("canvas_layout", d.id.0))
            .selected_text(current)
            .width(180.0)
            .show_ui(ui, |ui| {
                let (eye, target, fov) = match d.layout {
                    CanvasLayout::FromSeat {
                        eye,
                        target,
                        fov_deg,
                    } => (eye, target, fov_deg),
                    CanvasLayout::Across { eye, target, .. } => {
                        (eye, target, first_seat(viewpoints).2)
                    }
                    _ => first_seat(viewpoints),
                };
                let choices = [
                    (EACH_ITS_PART, CanvasLayout::EachItsPart),
                    (
                        FROM_SEAT,
                        CanvasLayout::FromSeat {
                            eye,
                            target,
                            fov_deg: fov,
                        },
                    ),
                    (
                        ACROSS,
                        CanvasLayout::Across {
                            eye,
                            target,
                            width: match d.layout {
                                CanvasLayout::Across { width, .. } => width,
                                _ => 8.0,
                            },
                        },
                    ),
                ];
                for (label, layout) in choices {
                    let r = ui.selectable_label(current == label, label);
                    note(ui, &format!("{menu} ▸ {label}"), &r);
                    if r.clicked() && current != label {
                        d.layout = layout;
                    }
                }
            })
            .response
            .on_hover_text(
                "How this canvas's picture lands on the screens that show it: each its own \
                 part, or thrown from one seat across them all",
            );
        note(ui, &menu, &r);
    });
    match &mut d.layout {
        CanvasLayout::FromSeat {
            eye,
            target,
            fov_deg,
        } => {
            point_row(ui, "Seat", eye);
            point_row(ui, "Looking at", target);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Field of view, top to bottom").weak());
                ui.add(
                    egui::DragValue::new(fov_deg)
                        .speed(0.2)
                        .range(5.0..=150.0)
                        .clamp_existing_to_range(false)
                        .suffix("°"),
                );
                from_viewpoint(ui, &name, viewpoints, eye, target, Some(fov_deg));
            });
            words(ui, &menu, ONE_SEAT_WORDS);
        }
        CanvasLayout::Across { eye, target, width } => {
            point_row(ui, "From", eye);
            point_row(ui, "Towards", target);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Width").weak());
                ui.add(
                    egui::DragValue::new(width)
                        .speed(0.05)
                        .range(0.01..=1000.0)
                        .clamp_existing_to_range(false)
                        .suffix(" m"),
                );
                from_viewpoint(ui, &name, viewpoints, eye, target, None);
            });
            words(ui, &menu, ACROSS_WORDS);
        }
        CanvasLayout::EachItsPart => {
            words(ui, &menu, &each_words());
        }
        CanvasLayout::Other(_) => {
            words(ui, &menu, LATER_WORDS);
        }
    }
}

/// The row's words, noted for the tests as "… ▸ Laid out ▸ words".
fn words(ui: &mut Ui, menu: &str, words: &str) {
    let r = ui.label(RichText::new(words).weak().small());
    note(ui, &format!("{menu} ▸ words"), &r);
}

/// A point's three numbers, in metres.
fn point_row(ui: &mut Ui, label: &str, p: &mut [f32; 3]) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).weak());
        for (axis, v) in ["x", "y", "z"].iter().zip(p.iter_mut()) {
            ui.label(RichText::new(*axis).weak().small());
            ui.add(
                egui::DragValue::new(v)
                    .speed(0.02)
                    .max_decimals(2)
                    .suffix(" m"),
            );
        }
    });
}

/// *From viewpoint ▸*: a saved viewpoint's eye, aim (and field of view)
/// copied in: a copy, so deleting the viewpoint changes nothing.
fn from_viewpoint(
    ui: &mut Ui,
    canvas: &str,
    viewpoints: &[Viewpoint],
    eye: &mut [f32; 3],
    target: &mut [f32; 3],
    fov: Option<&mut f32>,
) {
    let menu = format!("Displays ▸ {canvas} ▸ {FROM_VIEWPOINT}");
    let mut chosen = None;
    let r = ui.add_enabled_ui(!viewpoints.is_empty(), |ui| {
        ui.menu_button(format!("{FROM_VIEWPOINT} ⏷"), |ui| {
            for (i, v) in viewpoints.iter().enumerate() {
                let r = ui.button(&v.name);
                note(ui, &format!("{menu} ▸ {}", v.name), &r);
                if r.clicked() {
                    chosen = Some(i);
                    ui.close();
                }
            }
        })
    });
    let r = r.inner.response.on_hover_text(if viewpoints.is_empty() {
        format!(
            "Save a viewpoint first ({})",
            crate::ui::settings::STAGE_VIEWPOINTS.path()
        )
    } else {
        "Copy a saved viewpoint's place, aim and field of view here".to_string()
    });
    note(ui, &menu, &r);
    if let Some(v) = chosen.and_then(|i| viewpoints.get(i)) {
        *eye = v.eye;
        *target = v.target;
        if let Some(f) = fov {
            *f = v.fov_deg;
        }
    }
}
