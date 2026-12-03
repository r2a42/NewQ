//! Buses and speaker processing in the window: the *Buses* section of
//! Settings ▸ Audio outputs, each audio output's *Processing*, the grid of
//! crosspoints both a bus and a cue's matrix use, and the curve choice of a
//! fade. The model is `show::buses`; the mixer `media::audio::mixer`.

use super::{Action, db_slider, meter_bars, settings};
use crate::engine::Engine;
use crate::show::buses::{MAX_ALIGN_MS, MAX_BUS_CHANNELS, MAX_EQ_BANDS};
use crate::show::{
    AudioBus, BusId, Crosspoint, Curve, Duck, EqBand, EqKind, Limiter, Processing, Show,
};
use egui::{Align, Layout, RichText, Ui};

/// Notes a control's place for the tests (by name).
fn note(ui: &Ui, name: String, r: &egui::Response) {
    #[cfg(test)]
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<(String, egui::Rect)>>(egui::Id::new("audio_buses"))
            // Only what is in sight counts (not scrolled out of its area);
            // where it is in all is kept beside it.
            .push((name.clone(), r.rect.intersect(ui.clip_rect())))
    });
    #[cfg(test)]
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<(String, egui::Rect)>>(egui::Id::new("audio_buses_full"))
            .push((name, r.rect))
    });
    #[cfg(not(test))]
    let _ = (ui, name, r);
}

/// `note`, for the window's other parts.
pub(super) fn note_control(ui: &Ui, name: &str, r: &egui::Response) {
    note(ui, name.to_string(), r);
}

/// Where a control the tests named was drawn last.
#[cfg(test)]
pub(super) fn control(ctx: &egui::Context, name: &str) -> Option<egui::Rect> {
    ctx.data(|d| {
        d.get_temp::<Vec<(String, egui::Rect)>>(egui::Id::new("audio_buses"))
            .and_then(|v| v.iter().rev().find(|(n, _)| n == name).map(|(_, r)| *r))
    })
}

/// Where a control the tests named was drawn last, in sight or not.
#[cfg(test)]
pub(super) fn control_full(ctx: &egui::Context, name: &str) -> Option<egui::Rect> {
    ctx.data(|d| {
        d.get_temp::<Vec<(String, egui::Rect)>>(egui::Id::new("audio_buses_full"))
            .and_then(|v| v.iter().rev().find(|(n, _)| n == name).map(|(_, r)| *r))
    })
}

/// For the tests: forget the controls noted, before a frame draws them again.
#[cfg(test)]
pub(super) fn forget_controls(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.remove::<Vec<(String, egui::Rect)>>(egui::Id::new("audio_buses"));
        d.remove::<Vec<(String, egui::Rect)>>(egui::Id::new("audio_buses_full"));
    });
}

/// The fade curves to choose from (a fade cue's, a cue's own fades).
pub(super) fn fade_curve_combo(ui: &mut Ui, id: &str, curve: &mut Curve) {
    let r = egui::ComboBox::from_id_salt(id)
        .selected_text(curve.label())
        .show_ui(ui, |ui| {
            for c in Curve::FADES {
                let r = ui.selectable_value(curve, c, c.label());
                note(ui, format!("{id} ▸ {}", c.label()), &r);
            }
        });
    note(ui, id.to_string(), &r.response);
}

/// Width of a crosspoint's cell.
const CELL: f32 = 46.0;
/// Height of a row of crosspoints.
const ROW: f32 = 22.0;

/// A grid of crosspoints: a row for each of `rows` (`row_label`), a column
/// for each of `cols` device (or bus) channels. Click a dot to connect, drag
/// a level, right-click a level to take it away. Only the rows in sight are
/// drawn, so a 64-channel file is no slower than a stereo one.
pub(super) fn crosspoint_grid(
    ui: &mut Ui,
    id: &str,
    points: &mut Vec<Crosspoint>,
    rows: usize,
    cols: usize,
    row_label: &str,
) {
    let rows = rows.clamp(1, 256);
    let cols = cols.clamp(1, 64);
    // One area for both ways (an area inside another clips what it holds
    // away from the pointer); the first row is the column numbers.
    egui::ScrollArea::both()
        .id_salt((id, "grid"))
        .max_height(ROW * 10.0 + 8.0)
        .auto_shrink([false, true])
        .show_rows(ui, ROW, rows + 1, |ui, range| {
            for r in range {
                ui.horizontal(|ui| {
                    if r == 0 {
                        ui.add_sized([CELL, ROW], egui::Label::new(""));
                        for c in 0..cols {
                            ui.add_sized(
                                [CELL, ROW],
                                egui::Label::new(
                                    RichText::new(format!("{}", c + 1)).small().weak(),
                                ),
                            );
                        }
                        return;
                    }
                    ui.add_sized(
                        [CELL, ROW],
                        egui::Label::new(RichText::new(format!("{row_label} {r}")).small()),
                    );
                    for c in 0..cols {
                        cell(ui, id, points, r - 1, c);
                    }
                });
            }
        });
}

fn cell(ui: &mut Ui, id: &str, points: &mut Vec<Crosspoint>, r: usize, c: usize) {
    let at = points
        .iter()
        .position(|p| usize::from(p.from) == r && usize::from(p.to) == c);
    let name = format!("{id} {}→{}", r + 1, c + 1);
    match at {
        Some(i) => {
            let resp = ui.add_sized(
                [CELL, ROW],
                egui::DragValue::new(&mut points[i].db)
                    .range(-60.0..=12.0)
                    .speed(0.2)
                    .max_decimals(1),
            );
            note(ui, name, &resp);
            if resp.secondary_clicked() {
                points.remove(i);
            }
        }
        None => {
            let resp = ui
                .add_sized([CELL, ROW], egui::Button::new("·").small())
                .on_hover_text(format!("Send {} to {}", r + 1, c + 1));
            note(ui, name, &resp);
            if resp.clicked()
                && let (Ok(from), Ok(to)) = (u8::try_from(r), u16::try_from(c))
            {
                points.push(Crosspoint { from, to, db: 0.0 });
            }
        }
    }
}

/// The *Buses* section of Settings ▸ Audio outputs.
pub(super) fn buses_section(
    ui: &mut Ui,
    show: &mut Show,
    engine: &Engine,
    actions: &mut Vec<Action>,
) {
    settings::section(ui, &settings::BUSES.heading(), |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let r = ui.button("+ Add bus");
                note(ui, "Buses ▸ + Add bus".into(), &r);
                if r.clicked() {
                    actions.push(Action::AddBus);
                }
            });
        });
        ui.add(
            egui::Label::new(
                RichText::new(
                    "A bus gathers the cues sent to it: one level, mute, EQ and the rest for \
                     all of them, and a matrix to its audio output's channels. A fade cue can \
                     fade a bus.",
                )
                .weak()
                .small(),
            )
            .wrap(),
        );
        let outputs: Vec<_> = show
            .audio_outputs
            .iter()
            .map(|o| (o.id, o.name.clone()))
            .collect();
        let others: Vec<(BusId, String)> = show
            .audio_buses
            .iter()
            .map(|b| (b.id, b.name.clone()))
            .collect();
        // How many speakers each bus's audio output has (for one placed in the room).
        // (And how wide it is then: its highest speaker's channel.)
        let speakers: Vec<(usize, usize)> = show
            .audio_buses
            .iter()
            .map(|b| {
                b.output
                    .and_then(|o| show.audio_outputs.iter().find(|x| x.id == o))
                    .or_else(|| show.audio_outputs.first())
                    .map_or((0, 0), |o| {
                        let sp = o.placed_speakers();
                        let w = sp.iter().map(|s| usize::from(s.channel) + 1).max();
                        (sp.len(), w.unwrap_or(0))
                    })
            })
            .collect();
        for (n, b) in show.audio_buses.iter_mut().enumerate() {
            ui.separator();
            let room = (b.placed.is_some() && speakers[n].0 > 0).then_some(speakers[n].1);
            bus_rows(ui, n, b, &outputs, &others, engine, actions, room);
            super::room_audio::bus_placement(ui, &format!("Bus {}", n + 1), b, speakers[n].0);
        }
    });
}

/// `room`: it is placed in the room and its output has speakers (its
/// channels are then the speakers', as wide as this, and its own channels
/// and matrix unused).
#[allow(clippy::too_many_arguments)]
fn bus_rows(
    ui: &mut Ui,
    n: usize,
    b: &mut AudioBus,
    outputs: &[(crate::show::AudioOutputId, String)],
    others: &[(BusId, String)],
    engine: &Engine,
    actions: &mut Vec<Action>,
    room: Option<usize>,
) {
    let tag = format!("Bus {}", n + 1);
    ui.horizontal(|ui| {
        let r = ui.add(egui::TextEdit::singleline(&mut b.name).desired_width(140.0));
        note(ui, format!("{tag} ▸ Name"), &r);
        let r = ui.checkbox(&mut b.mute, "Mute");
        note(ui, format!("{tag} ▸ Mute"), &r);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let r = ui.small_button("Remove");
            note(ui, format!("{tag} ▸ Remove"), &r);
            if r.clicked() {
                actions.push(Action::RemoveBus(b.id));
            }
        });
    });
    egui::Grid::new(("bus", b.id.0))
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.label("Level");
            ui.horizontal(|ui| {
                let r = db_slider(ui, &mut b.level_db);
                note(ui, format!("{tag} ▸ Level"), &r);
                if engine.bus_faded(b.id) {
                    let now = engine.bus_level(b.id).unwrap_or(b.level_db);
                    ui.label(
                        RichText::new(format!("faded to {}", db_words(now)))
                            .weak()
                            .small(),
                    );
                    let r = ui
                        .small_button("Put back")
                        .on_hover_text("Back to its own level, at once");
                    note(ui, format!("{tag} ▸ Put back"), &r);
                    if r.clicked() {
                        actions.push(Action::ResetBus(b.id));
                    }
                }
            });
            ui.end_row();
            if room.is_none() {
                ui.label("Channels");
                let mut ch = b.channels.clamp(1, MAX_BUS_CHANNELS);
                let r = ui.add(egui::DragValue::new(&mut ch).range(1..=MAX_BUS_CHANNELS));
                note(ui, format!("{tag} ▸ Channels"), &r);
                b.channels = ch;
                ui.end_row();
            }
            ui.label("Plays on");
            let shown = b
                .output
                .and_then(|id| outputs.iter().find(|o| o.0 == id))
                .map_or_else(|| "The first audio output".to_string(), |o| o.1.clone());
            egui::ComboBox::from_id_salt(("bus_output", b.id.0))
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut b.output, None, "The first audio output");
                    for (id, name) in outputs {
                        ui.selectable_value(&mut b.output, Some(*id), name);
                    }
                });
            ui.end_row();
        });
    let cols = engine
        .audio
        .device_status(b.output)
        .map_or(2, |d| usize::from(d.channels))
        .max(
            b.matrix
                .iter()
                .map(|p| usize::from(p.to) + 1)
                .max()
                .unwrap_or(0),
        );
    if room.is_some() {
        ui.label(
            RichText::new(
                "Placed in the room: its cues are panned over its audio output's speakers \
                 (below), so it has no matrix of its own.",
            )
            .weak()
            .small(),
        );
    } else if b.matrix.is_empty() {
        ui.label(
            RichText::new("Its channels play on the device's first channels, one to one.")
                .weak()
                .small(),
        );
    }
    if room.is_none() {
        let mut points = b.matrix.clone();
        crosspoint_grid(
            ui,
            &format!("{tag} matrix"),
            &mut points,
            b.width(),
            cols,
            "Bus",
        );
        if points.is_empty()
            && let Some(last) = b.matrix.first()
        {
            // No crosspoints would be one to one: the last one taken away is
            // silent instead.
            points.push(Crosspoint {
                db: crate::show::MIN_DB,
                ..*last
            });
        }
        if points != b.matrix {
            b.matrix = points;
        }
    }
    if let Some(s) = engine.audio.bus_shared(b.id) {
        // (Placed in the room: a meter for each speaker's channel.)
        let width = room.unwrap_or_else(|| b.width());
        meter_bars(ui, &s.peaks(width));
        let d = s.ducked_db();
        if d < -0.1 {
            ui.label(RichText::new(format!("Ducked {d:.1} dB")).small());
        }
    }
    let r = egui::CollapsingHeader::new(if b.processing.is_active() {
        "Processing •"
    } else {
        "Processing"
    })
    .id_salt(("bus_processing", b.id.0))
    .show(ui, |ui| {
        processing_editor(ui, &tag, &mut b.processing, others, Some(b.id));
    });
    note(ui, format!("{tag} ▸ Processing"), &r.header_response);
}

fn db_words(db: f32) -> String {
    if db <= crate::show::MIN_DB {
        "-∞ dB".into()
    } else {
        format!("{db:.1} dB")
    }
}

/// An audio output's or a bus's processing: EQ bands, a delay to line the
/// speakers up, a limiter, ducking under a bus. `tag` names it for the tests
/// ("Bus 1", "Audio 1"); `own` is the bus itself (it can't duck itself).
pub(super) fn processing_editor(
    ui: &mut Ui,
    tag: &str,
    p: &mut Processing,
    buses: &[(BusId, String)],
    own: Option<BusId>,
) {
    ui.label(RichText::new("EQ").strong());
    let mut remove = None;
    for (i, band) in p.eq.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let r = ui.checkbox(&mut band.on, "");
            note(ui, format!("{tag} ▸ EQ {} ▸ On", i + 1), &r);
            egui::ComboBox::from_id_salt((tag, "band", i))
                .width(96.0)
                .selected_text(band.kind.label())
                .show_ui(ui, |ui| {
                    for k in EqKind::ALL {
                        ui.selectable_value(&mut band.kind, k, k.label());
                    }
                });
            let r = ui.add(
                egui::DragValue::new(&mut band.freq)
                    .range(10.0..=24_000.0)
                    .speed(5.0)
                    .suffix(" Hz"),
            );
            note(ui, format!("{tag} ▸ EQ {} ▸ Frequency", i + 1), &r);
            if band.kind.has_gain() {
                let r = ui.add(
                    egui::DragValue::new(&mut band.gain_db)
                        .range(-24.0..=24.0)
                        .speed(0.1)
                        .suffix(" dB"),
                );
                note(ui, format!("{tag} ▸ EQ {} ▸ Gain", i + 1), &r);
            }
            if band.kind == EqKind::Peak {
                ui.add(
                    egui::DragValue::new(&mut band.q)
                        .range(0.1..=20.0)
                        .speed(0.02)
                        .prefix("Q "),
                );
            }
            if ui
                .small_button("×")
                .on_hover_text("Remove this band")
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        p.eq.remove(i);
    }
    if p.eq.len() < MAX_EQ_BANDS {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Add").weak().small());
            for k in EqKind::ALL {
                let r = ui.small_button(k.label());
                note(ui, format!("{tag} ▸ Add {}", k.label()), &r);
                if r.clicked() {
                    p.eq.push(EqBand::new(k));
                }
            }
        });
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Delay").strong()).on_hover_text(
            "Holds this sound back to line the speakers up (sound goes about 34 cm a millisecond)",
        );
        let r = ui.add(
            egui::DragValue::new(&mut p.delay_ms)
                .range(0.0..=MAX_ALIGN_MS)
                .speed(0.1)
                .max_decimals(2)
                .suffix(" ms"),
        );
        note(ui, format!("{tag} ▸ Delay"), &r);
    });
    ui.horizontal(|ui| {
        let mut on = p.limiter.is_some();
        let r = ui.checkbox(&mut on, RichText::new("Limiter").strong());
        note(ui, format!("{tag} ▸ Limiter"), &r);
        if on != p.limiter.is_some() {
            p.limiter = on.then(Limiter::default);
        }
        if let Some(l) = &mut p.limiter {
            let r = ui.add(
                egui::DragValue::new(&mut l.threshold_db)
                    .range(-40.0..=0.0)
                    .speed(0.1)
                    .prefix("at ")
                    .suffix(" dB"),
            );
            note(ui, format!("{tag} ▸ Limiter ▸ Threshold"), &r);
            ui.add(
                egui::DragValue::new(&mut l.release_ms)
                    .range(1.0..=2000.0)
                    .speed(1.0)
                    .prefix("release ")
                    .suffix(" ms"),
            );
        }
    });
    let choices: Vec<&(BusId, String)> = buses.iter().filter(|b| Some(b.0) != own).collect();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Ducked by").strong());
        let shown = p
            .duck
            .and_then(|d| buses.iter().find(|b| b.0 == d.by))
            .map_or("Nothing", |b| b.1.as_str())
            .to_string();
        let r = egui::ComboBox::from_id_salt((tag, "duck"))
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if ui.selectable_label(p.duck.is_none(), "Nothing").clicked() {
                    p.duck = None;
                }
                for (id, name) in &choices {
                    let r = ui.selectable_label(p.duck.is_some_and(|d| d.by == *id), name);
                    note(ui, format!("{tag} ▸ Ducked by ▸ {name}"), &r);
                    if r.clicked() {
                        p.duck = Some(match p.duck {
                            Some(d) => Duck { by: *id, ..d },
                            None => Duck::by(*id),
                        });
                    }
                }
            });
        note(ui, format!("{tag} ▸ Ducked by"), &r.response);
    });
    if let Some(d) = &mut p.duck {
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::DragValue::new(&mut d.amount_db)
                    .range(0.0..=60.0)
                    .speed(0.2)
                    .prefix("down ")
                    .suffix(" dB"),
            );
            note(ui, format!("{tag} ▸ Ducked by ▸ Amount"), &r);
            ui.add(
                egui::DragValue::new(&mut d.attack_ms)
                    .range(0.0..=5000.0)
                    .speed(1.0)
                    .prefix("attack ")
                    .suffix(" ms"),
            );
            ui.add(
                egui::DragValue::new(&mut d.release_ms)
                    .range(0.0..=10_000.0)
                    .speed(5.0)
                    .prefix("release ")
                    .suffix(" ms"),
            );
            ui.add(
                egui::DragValue::new(&mut d.threshold_db)
                    .range(-80.0..=0.0)
                    .speed(0.5)
                    .prefix("when over ")
                    .suffix(" dB"),
            );
        });
    }
    if choices.is_empty() && p.duck.is_none() {
        ui.label(
            RichText::new("Add a bus (a voice-over, say) to duck this under it.")
                .weak()
                .small(),
        );
    }
}

/// A cue's *Bus* row in the inspector: straight to its audio output, or to
/// a bus.
pub(super) fn cue_bus_combo(ui: &mut Ui, show_buses: &[(BusId, String)], bus: &mut Option<BusId>) {
    let shown = bus
        .and_then(|id| show_buses.iter().find(|b| b.0 == id))
        .map_or_else(
            || "None: straight to the output".to_string(),
            |b| b.1.clone(),
        );
    let r = egui::ComboBox::from_id_salt("cue_bus")
        .selected_text(shown)
        .show_ui(ui, |ui| {
            let r = ui.selectable_value(bus, None, "None: straight to the output");
            note(ui, "Cue ▸ Bus ▸ None".into(), &r);
            for (id, name) in show_buses {
                let r = ui.selectable_value(bus, Some(*id), name);
                note(ui, format!("Cue ▸ Bus ▸ {name}"), &r);
            }
        });
    note(ui, "Cue ▸ Bus".into(), &r.response);
}

#[cfg(test)]
#[path = "audio_buses_tests.rs"]
mod tests;
