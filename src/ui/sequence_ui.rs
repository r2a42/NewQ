//! Image sequences in the control window (`media::sequence`): the question
//! when a picked picture is a frame of a numbered sequence, *Cue ▸ Add ▸
//! Image sequence…* (from one of its files or from its folder), and the
//! sequence's part of a video cue's page (pattern, frames, rate, gaps).
//!
//! Folders are read on threads (the file dialog's, or a scan of the page's),
//! never on the main loop, which runs the show.

use crate::media::sequence::{self, Found};
use crate::show::{CueType, ImageSequence, MediaCue};
use egui::{RichText, Ui};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::{Action, STOP_RED, UiState};

/// A picked picture is a frame of a sequence: use the whole sequence, or the
/// picture alone? (`ty`: what was being added.)
#[derive(Clone, Debug)]
pub struct SeqQuestion {
    pub picked: PathBuf,
    pub ty: CueType,
    pub found: Found,
}

/// What a file dialog's thread found beside the file it picked (or in the
/// folder): read by the action the answer becomes, on the main loop.
pub type Offer = std::sync::Arc<parking_lot::Mutex<Option<(PathBuf, Option<Found>)>>>;

/// Called on a file dialog's thread with what was picked: the sequence it is
/// part of (a file) or holds (a folder), if any, kept in `offer`.
pub fn look_beside(offer: &Offer, picked: &Path, folder: bool) {
    let found = if folder {
        sequence::detect_in_folder(picked)
    } else if sequence::is_still(picked) {
        sequence::detect(picked)
    } else {
        None
    };
    *offer.lock() = Some((picked.to_path_buf(), found));
}

/// What a dialog's thread found for `picked` (taken: asked once).
pub fn take_offer(offer: &Offer, picked: &Path) -> Option<Option<Found>> {
    let mut o = offer.lock();
    match o.as_ref() {
        Some((p, _)) if p == picked => o.take().map(|(_, f)| f),
        _ => None,
    }
}

/// The rate a new sequence plays at.
pub fn new_rate() -> f64 {
    sequence::DEFAULT_FPS
}

/// A button of the question: it never takes the keyboard (Space and Enter
/// stay the show's GO).
fn button(ui: &mut Ui, label: &str, strong: bool) -> bool {
    let text = if strong {
        RichText::new(label).strong()
    } else {
        RichText::new(label)
    };
    let r = ui.add(egui::Button::new(text).sense(egui::Sense::CLICK));
    #[cfg(test)]
    ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<(String, egui::Rect)>>(egui::Id::new("sequence_buttons"))
            .push((label.to_string(), r.rect))
    });
    r.clicked()
}

/// The question, if one is up. Esc is "Cancel".
pub fn question(ctx: &egui::Context, st: &mut UiState, actions: &mut Vec<Action>) {
    #[cfg(test)]
    ctx.data_mut(|d| d.remove::<Vec<(String, egui::Rect)>>(egui::Id::new("sequence_buttons")));
    let Some(q) = st.seq_question.clone() else {
        return;
    };
    let mut done = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    egui::Modal::new(egui::Id::new("sequence_question")).show(ctx, |ui| {
        ui.set_max_width(460.0);
        let f = &q.found;
        let name = q
            .picked
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        ui.heading("An image sequence?");
        ui.add_space(4.0);
        ui.label(format!(
            "{name} is one of {} numbered pictures ({}). They can play as a video, one \
             picture a frame, at {} frames a second (changeable on the cue's page).",
            f.count,
            f.pattern.shown(),
            sequence::fps_words(new_rate()),
        ));
        if let Some(gaps) = f.gap_words() {
            ui.label(RichText::new(gaps).color(STOP_RED).small());
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if button(
                ui,
                &format!("Use the whole sequence ({} frames)", f.count),
                true,
            ) {
                actions.push(Action::AddSequence(f.file.clone(), f.sequence(new_rate())));
                done = true;
            }
            let alone = if q.ty == CueType::Image {
                "Just this picture"
            } else {
                "Just this file"
            };
            if button(ui, alone, false) {
                actions.push(Action::AddCueFileAsIs(q.ty, q.picked.clone()));
                done = true;
            }
            if button(ui, "Cancel", false) {
                done = true;
            }
        });
    });
    if done {
        st.seq_question = None;
    }
}

/// How often a sequence's folder is read again while its page is up.
const SCAN_EVERY: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Scan {
    found: Option<Option<Found>>,
    asked: Option<Instant>,
    pending: Option<Receiver<Option<Found>>>,
}

/// Sequences' folders as last read for their pages, by pattern, read on
/// threads.
#[derive(Default)]
pub struct Scans(HashMap<PathBuf, Scan>);

impl Scans {
    /// What the folder of the sequence `file` names holds, as last read
    /// (None: not read yet; asked again on a thread if it is time).
    pub fn of(&mut self, file: &Path, ctx: &egui::Context) -> Option<Option<Found>> {
        if self.0.len() > 64 {
            self.0.clear();
        }
        let s = self.0.entry(file.to_path_buf()).or_default();
        if let Some(rx) = &s.pending {
            match rx.try_recv() {
                Ok(f) => {
                    s.found = Some(f);
                    s.pending = None;
                }
                Err(TryRecvError::Disconnected) => s.pending = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let due = s.asked.is_none_or(|t| t.elapsed() >= SCAN_EVERY);
        if due && s.pending.is_none() {
            s.asked = Some(Instant::now());
            let (tx, rx) = std::sync::mpsc::channel();
            let f = file.to_path_buf();
            let c = ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("sequence-scan".into())
                .spawn(move || {
                    let _ = tx.send(sequence::rescan(&f));
                    c.request_repaint();
                });
            if spawned.is_ok() {
                s.pending = Some(rx);
            }
        }
        s.found.clone()
    }
}

/// A video cue's sequence rows, above its file's: what it is, its rate
/// (edited here), and how its folder stands. Also, for a video whose file
/// is a pattern with no sequence (what an older NewQ leaves when it saves
/// one), a way to read it as one again.
pub fn inspector(ui: &mut Ui, m: &mut MediaCue, scans: &mut Scans) {
    if m.file.as_os_str().is_empty() {
        return;
    }
    let Some(seq) = m.sequence else {
        if sequence::looks_like_pattern(&m.file) {
            let found = scans.of(&m.file, ui.ctx()).flatten();
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        "This file names numbered pictures, but how they play was lost (an \
                         older NewQ saved the show).",
                    )
                    .small()
                    .weak(),
                );
                if let Some(f) = found
                    && ui
                        .button(format!("Play its {} frames as a sequence", f.count))
                        .clicked()
                {
                    m.sequence = Some(f.sequence(new_rate()));
                }
            });
            ui.separator();
        }
        return;
    };
    egui::Grid::new("sequence")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Image sequence");
            #[cfg(test)]
            ui.data_mut(|d| {
                d.insert_temp(
                    egui::Id::new("sequence_summary"),
                    sequence::summary(&m.file, &seq),
                )
            });
            ui.label(RichText::new(sequence::summary(&m.file, &seq)).strong())
                .on_hover_text(m.file.display().to_string());
            ui.end_row();
            ui.label("Frame rate");
            ui.horizontal(|ui| {
                let mut fps = seq.safe().fps;
                let r = ui.add(
                    egui::DragValue::new(&mut fps)
                        .range(sequence::MIN_FPS..=sequence::MAX_FPS)
                        .speed(0.1)
                        .max_decimals(3)
                        .suffix(" fps"),
                );
                #[cfg(test)]
                ui.data_mut(|d| d.insert_temp(egui::Id::new("sequence_rate"), r.rect));
                for common in [24.0, 25.0, 30.0, 50.0, 60.0] {
                    if ui
                        .selectable_label((fps - common).abs() < 1e-9, sequence::fps_words(common))
                        .clicked()
                    {
                        fps = common;
                    }
                }
                if r.changed() || (fps - seq.safe().fps).abs() > 1e-9 {
                    if let Some(s) = &mut m.sequence {
                        s.fps = fps;
                    }
                }
            });
            ui.end_row();
            match scans.of(&m.file, ui.ctx()) {
                None => {}
                Some(None) => {
                    ui.label("");
                    ui.label(
                        RichText::new("None of its frames are in its folder.").color(STOP_RED),
                    );
                    ui.end_row();
                }
                Some(Some(f)) => {
                    let gaps = f.gap_words();
                    let same = f.start == seq.safe().start && f.count == seq.safe().count;
                    if let Some(g) = &gaps {
                        ui.label("");
                        ui.label(RichText::new(g).small().color(STOP_RED));
                        ui.end_row();
                    }
                    if !same {
                        ui.label("");
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Its folder now has {} frames in a row from {}.",
                                    f.count,
                                    f.pattern.frame_name(f.start)
                                ))
                                .small(),
                            );
                            if ui.button("Use them").clicked() {
                                m.sequence = Some(ImageSequence {
                                    start: f.start,
                                    count: f.count,
                                    fps: seq.fps,
                                });
                            }
                        });
                        ui.end_row();
                    }
                }
            }
        });
    ui.separator();
}

#[cfg(test)]
#[path = "sequence_ui_tests.rs"]
mod tests;
