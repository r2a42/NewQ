//! A display's *MPCDI* row on Settings ▸ Displays (gaps plan, "Projection
//! rules"): *Use an MPCDI file…*, which of its regions (projectors) this
//! display is, on or off, and how the file stands, in words. While it is on
//! and its picture is ready, the file's warp and blend replace the
//! display's own corner pin, mesh and edge blend, which are kept as they
//! were and come back when it is turned off or removed.
//!
//! The file chosen is read (its layout only) on an "mpcdi-import" thread
//! tied to the show it was chosen in (`UiState::show_epoch`): an answer for
//! a show since closed sets nothing.

use super::stage_edit::note;
use super::{Action, DialogFor, STOP_RED, UiState};
use crate::mpcdi_live::Status;
use crate::show::{MpcdiRef, OutputConfig, OutputId};
use egui::{RichText, Ui};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

/// What a file chosen with *Use an MPCDI file…* read as: its regions (id,
/// label), or why it can't be used.
pub type Imported = Result<Vec<(String, String)>, String>;

/// What the app and the Displays page share of the displays' MPCDI files.
#[derive(Default)]
pub struct MpcdiShared {
    /// How each display's file stands (`mpcdi_live::MpcdiLive::status`).
    pub status: HashMap<OutputId, Status>,
    /// Each file's regions as read, for the region chooser.
    pub regions: BTreeMap<PathBuf, Vec<(String, String)>>,
    /// Files being read for *Use an MPCDI file…*: the show it was asked in,
    /// the display, the file.
    pub imports: Vec<(u64, OutputId, PathBuf, Receiver<Imported>)>,
    /// Why the last file chosen for a display wasn't used, in the show
    /// `refused_in` (another show's are let go: ids repeat across shows).
    pub refused: HashMap<OutputId, String>,
    pub refused_in: u64,
}

/// The row's controls' names (for the tests' clicks).
pub fn control(display: &str, what: &str) -> String {
    format!("Displays ▸ {display} ▸ MPCDI ▸ {what}")
}

pub const USE: &str = "Use an MPCDI file…";

/// Read the layout of `path`, chosen for `display`, on a thread.
pub(super) fn start_import(
    st: &mut UiState,
    display: OutputId,
    path: PathBuf,
) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let at = path.clone();
    std::thread::Builder::new()
        .name("mpcdi-import".into())
        .spawn(move || {
            let said = tx.clone();
            let _said = crate::crash::OnPanic(move || {
                let _ = said.send(Err("reading it stopped unexpectedly".into()));
            });
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::mpcdi::read_layout(&at).map(|l| {
                    let one = l.one_buffer();
                    l.regions
                        .iter()
                        .map(|r| (r.id.clone(), r.label(one)))
                        .collect()
                })
            }))
            .unwrap_or_else(|_| Err("it looks damaged: it couldn't be read".into()));
            let _ = tx.send(read);
        })
        .map_err(|e| e.to_string())?;
    st.mpcdi.imports.push((st.show_epoch, display, path, rx));
    Ok(())
}

/// The files read for *Use an MPCDI file…* since last looked: each sets its
/// display's file (with the first region no other display uses of it), or
/// says why not on the row. One asked for in another show (`show_epoch`)
/// is dropped, read or not.
pub(super) fn take_imports(st: &mut UiState, show: &crate::show::Show) -> Vec<Action> {
    let epoch = st.show_epoch;
    st.mpcdi.imports.retain(|(asked_in, ..)| *asked_in == epoch);
    if st.mpcdi.refused_in != epoch {
        st.mpcdi.refused.clear();
        st.mpcdi.refused_in = epoch;
    }
    let mut out = Vec::new();
    st.mpcdi.imports.retain(|(_, display, path, rx)| {
        let answer = match rx.try_recv() {
            Ok(a) => a,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => Err("reading it stopped unexpectedly".into()),
        };
        match answer {
            Ok(regions) => {
                let taken: Vec<&str> = show
                    .outputs
                    .iter()
                    .filter(|o| o.id != *display)
                    .filter_map(|o| o.mpcdi.as_ref())
                    .filter(|m| m.path == *path)
                    .map(|m| m.region.as_str())
                    .collect();
                let region = regions
                    .iter()
                    .find(|(id, _)| !taken.contains(&id.as_str()))
                    .or(regions.first())
                    .map(|(id, _)| id.clone())
                    .unwrap_or_default();
                out.push(Action::SetMpcdi(
                    *display,
                    Some(MpcdiRef::new(path.clone(), region)),
                ));
            }
            Err(why) => out.push(Action::MpcdiRefused(
                *display,
                format!(
                    "{} can't be used: {why}.",
                    crate::mpcdi_live::file_name(path)
                ),
            )),
        }
        false
    });
    out
}

/// The *MPCDI* rows of display `d`.
pub(super) fn editor(ui: &mut Ui, d: &mut OutputConfig, st: &UiState, actions: &mut Vec<Action>) {
    let name = d.name.clone();
    let reading = st.mpcdi.imports.iter().any(|(_, id, ..)| *id == d.id);
    ui.horizontal(|ui| {
        ui.label("MPCDI");
        let r = ui
            .add_enabled(
                !reading,
                egui::Button::new(if d.mpcdi.is_some() {
                    "Another file…"
                } else {
                    USE
                }),
            )
            .on_hover_text(
                "Use the warp and blend another system's camera line-up made for this \
                 projector (an .mpcdi file, version 2: VIOSO, Scalable and others write it). \
                 While it is on, it replaces this display's own corner pin, mesh and edge \
                 blend, which are kept and come back when it is off.",
            );
        note(ui, &control(&name, USE), &r);
        if r.clicked() {
            actions.push(Action::AskFile(DialogFor::MpcdiFile(d.id)));
        }
        if reading {
            ui.spinner();
        }
    });
    if let Some(why) = st.mpcdi.refused.get(&d.id) {
        ui.label(RichText::new(why).color(STOP_RED).small());
    }
    let Some(m) = d.mpcdi.as_mut() else {
        return;
    };
    ui.horizontal(|ui| {
        let r = ui
            .checkbox(&mut m.on, "On")
            .on_hover_text("Off: the display's own corner pin, mesh and edge blend, as they were.");
        note(ui, &control(&name, "On"), &r);
        ui.label(
            RichText::new(crate::mpcdi_live::file_name(&m.path))
                .small()
                .strong(),
        )
        .on_hover_text(m.path.display().to_string());
        let regions = st.mpcdi.regions.get(&m.path).cloned().unwrap_or_default();
        let shown = regions
            .iter()
            .find(|(id, _)| *id == m.region)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| {
                if m.region.is_empty() {
                    "choose…".to_string()
                } else {
                    m.region.clone()
                }
            });
        ui.label("Region");
        let combo = egui::ComboBox::from_id_salt(("mpcdi_region", d.id.0))
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for (id, label) in &regions {
                    let r = ui.selectable_label(m.region == *id, label);
                    note(ui, &control(&name, &format!("Region ▸ {label}")), &r);
                    if r.clicked() {
                        m.region = id.clone();
                    }
                }
            });
        let combo = combo
            .response
            .on_hover_text("Which of the file's projectors (its regions) this display is.");
        note(ui, &control(&name, "Region"), &combo);
        let r = ui
            .small_button("Remove")
            .on_hover_text("Stop using the file: the display's own warp and blend come back.");
        note(ui, &control(&name, "Remove"), &r);
        if r.clicked() {
            actions.push(Action::SetMpcdi(d.id, None));
        }
    });
    let words = match (m.on, st.mpcdi.status.get(&d.id)) {
        (false, _) => (
            "Off: the display's own corner pin, mesh and edge blend are used.".to_string(),
            None,
        ),
        (true, Some(s)) => (
            s.words(&crate::mpcdi_live::file_name(&m.path), &m.region),
            s.is_failure().then_some(STOP_RED),
        ),
        (true, None) => ("Reading…".to_string(), None),
    };
    let label = RichText::new(words.0).small();
    ui.add(
        egui::Label::new(match words.1 {
            Some(c) => label.color(c),
            None => label.weak(),
        })
        .wrap(),
    );
}

/// Said under the corner pin and the edge blend of a display whose MPCDI
/// file is on.
pub const SET_ASIDE: &str = "The MPCDI file's warp and blend are used in place of these while \
     it is on (these stay as they are, for when it is off or not ready).";
