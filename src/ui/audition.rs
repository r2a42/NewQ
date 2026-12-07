//! The Audition window (Window ▸ Audition): what is auditioning, with Stop and
//! Stop all, what its cues would have sent, and its picture. The audition
//! itself is `crate::audition`; this only draws it and asks for actions.

use super::*;
use crate::audition::Audition;

/// The governor's name for the Audition window's picture (drawn through
/// `Slot::View(dock::AUDITION_PREVIEW, 0)`).
pub const AUDITION_PICTURE: crate::preview_pace::PreviewId =
    crate::preview_pace::PreviewId::Other("audition", 0);

/// The words at the top of the window: it never reaches the house.
pub const NEVER_THE_HOUSE: &str = "Heard and seen here only: never on a display, a house audio \
                                   output or the show network. Send and timecode cues say what \
                                   they would send.";

/// Do `a`, an audition's action (`ui::apply` hands them here). Allowed in Show
/// mode and on a follower: an audition changes nothing of the show.
pub(super) fn apply(a: Action, show: &Show, engine: &Engine, st: &mut UiState) {
    let output = st.prefs.audition_output.clone();
    // What it said of the last action is over.
    st.audition_note = None;
    if st.test_locked {
        st.audition.stop_all();
        engine_note(
            st,
            format!(
                "A test is running: stop it ({}) to audition",
                TEST_MODE_ITEM.path()
            ),
        );
        return;
    }
    // An audition opens the window: its picture is wanted from the start
    // (unless it is turned off), so a film starts with its picture.
    if matches!(
        a,
        Action::AuditionCue(_) | Action::AuditionSelected | Action::AuditionFromHere
    ) {
        st.show_audition = true;
        st.audition.set_pictures(pictures_wanted(st));
    }
    match a {
        Action::AuditionCue(id) => {
            st.show_audition = true;
            st.audition.cue(show, engine, output.as_ref(), id);
        }
        Action::AuditionSelected => {
            if let Some(id) = st.selected {
                st.show_audition = true;
                st.audition.cue(show, engine, output.as_ref(), id);
            }
        }
        Action::AuditionFromHere => {
            st.show_audition = true;
            if !st.audition.play_from_here(show, engine, output.as_ref()) {
                engine_note(st, "Nothing stands by to audition from".into());
            }
        }
        Action::AuditionStop(instance) => st.audition.stop(instance),
        Action::AuditionStopWaiting(cue) => st.audition.stop_waiting(cue),
        Action::AuditionStopAll => st.audition.stop_all(),
        // (`ui::apply` takes these itself.)
        Action::AuditionFromMenu(_) | Action::MenuOpened(_) => {}
        Action::ToggleAudition => st.show_audition = !st.show_audition,
        _ => {}
    }
}

/// Whether the audition decodes pictures: its window is open and neither its
/// picture nor the previews are turned off. Never by the governor's level: it
/// pauses the previews by itself under load, and a film started then would
/// be sound alone for its whole run. (Its drawing is paced by the governor.)
pub fn pictures_wanted(st: &UiState) -> bool {
    st.show_audition && !st.prefs.audition_picture_off && !st.prefs.previews_off
}

/// A line for the window (the audition's own engine says the rest).
fn engine_note(st: &mut UiState, words: String) {
    st.audition_note = Some(words);
}

/// The Audition window, while `UiState::show_audition`.
pub(super) fn window(
    ctx: &egui::Context,
    show: &Show,
    st: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !st.show_audition {
        return;
    }
    let mut open = true;
    egui::Window::new("Audition")
        .id(egui::Id::new("audition_window"))
        .open(&mut open)
        .collapsible(false)
        .default_width(420.0)
        // Below the transport (GO, Pause, Stop All), at the right.
        .default_pos(ctx.content_rect().right_top() + egui::vec2(-440.0, 140.0))
        .show(ctx, |ui| body(ui, show, st, actions));
    if !open {
        st.show_audition = false;
    }
}

fn body(ui: &mut Ui, show: &Show, st: &mut UiState, actions: &mut Vec<Action>) {
    ui.label(RichText::new(NEVER_THE_HOUSE).weak().small());
    let a: &Audition = &st.audition;
    let output = st.prefs.audition_output.as_ref();
    if let Some(why) = a.stopped() {
        ui.label(RichText::new(why).strong().color(STOP_RED));
    } else if let Some(why) = a.refused() {
        ui.label(RichText::new(why).strong().color(STOP_RED));
    }
    match a.silent_because(output, &settings::AUDITION.path()) {
        Some(why) => {
            ui.label(RichText::new(why).small().color(PREWAIT));
        }
        None => {
            if let Some(o) = output {
                ui.label(RichText::new(format!("Heard on {}", o.words())).small());
            }
        }
    }
    ui.horizontal(|ui| {
        let picked = st.selected.and_then(|id| show.cue(id));
        let b = ui
            .add_enabled(picked.is_some(), egui::Button::new("🎧 Audition selected"))
            .on_hover_text("Ctrl+Shift+A");
        #[cfg(test)]
        note(ui, "audition_selected", b.rect);
        if b.clicked() {
            actions.push(Action::AuditionSelected);
        }
        let b = ui
            .button("🎧 Audition from here")
            .on_hover_text("The cue standing by, and what it continues into");
        #[cfg(test)]
        note(ui, "audition_from_here", b.rect);
        if b.clicked() {
            actions.push(Action::AuditionFromHere);
        }
        let rows = a.rows();
        let b = ui.add_enabled(!rows.is_empty(), egui::Button::new("⏹ Stop all"));
        #[cfg(test)]
        note(ui, "audition_stop_all", b.rect);
        if b.clicked() {
            actions.push(Action::AuditionStopAll);
        }
    });
    if let Some(n) = &st.audition_note {
        ui.label(RichText::new(n).small().color(PREWAIT));
    }
    ui.separator();
    let rows = a.rows();
    if rows.is_empty() {
        ui.label(RichText::new("Nothing is auditioning.").weak());
    }
    egui::Grid::new("audition_rows")
        .num_columns(3)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            for (i, r) in rows.iter().enumerate() {
                let name = format!("{} {}", r.number, r.name);
                ui.label(name.trim());
                let time = if r.waiting {
                    format!("pre-wait {}", fmt_time(r.elapsed))
                } else {
                    match r.duration {
                        Some(d) => format!("{} / {}", fmt_time(r.elapsed), fmt_time(d)),
                        None => fmt_time(r.elapsed),
                    }
                };
                // (As the Active panel: the theme's font, quiet.)
                let t = ui.label(RichText::new(time).color(theme::TEXT_WEAK));
                #[cfg(test)]
                note(ui, &format!("audition_time_{i}"), t.rect);
                let _ = t;
                let b = ui.small_button("⏹ Stop");
                #[cfg(test)]
                note(ui, &format!("audition_stop_{i}"), b.rect);
                #[cfg(not(test))]
                let _ = i;
                if b.clicked() {
                    actions.push(match r.instance {
                        Some(i) => Action::AuditionStop(i),
                        None => Action::AuditionStopWaiting(r.cue),
                    });
                }
                ui.end_row();
            }
        });
    let said: Vec<_> = a.said().collect();
    if !said.is_empty() {
        ui.separator();
        ui.label(RichText::new("Not sent (audition)").strong());
        for s in said.iter().rev().take(6) {
            ui.label(
                RichText::new(
                    format!("{} {}: {}", s.number, s.name, s.words)
                        .trim()
                        .to_string(),
                )
                .small(),
            );
        }
    }
    if let Some(m) = a.messages().last() {
        ui.label(RichText::new(m).small().weak());
    }
    if st.prefs.audition_picture_off {
        return;
    }
    let Some(p) = st.audition_preview.as_ref() else {
        return;
    };
    ui.separator();
    let width = ui.available_width().max(160.0);
    let space = preview::space_size(p.canvas, width, 320.0, 0.75);
    let (bars, _) = ui.allocate_exact_size(space, Sense::hover());
    let rect = preview::fit_picture(p.canvas, bars);
    #[cfg(test)]
    note(ui, "audition_picture", rect);
    ui.painter().rect_filled(bars, 0.0, Color32::BLACK);
    preview::outline(ui, rect, bars);
    // Every preview asks the one governor, and gives way to the displays.
    let pace = preview_pace(st, AUDITION_PICTURE, p.id.0);
    ui.painter().add(preview::callback(
        rect,
        OutputPreview {
            groups: vec![OutputGroup {
                layers: p.layers.clone(),
                geometry: Geometry {
                    canvas: p.picture,
                    warp: p.warp,
                    pin: p.warp,
                    mesh: p.mesh.clone(),
                    slice: p.slice,
                },
            }],
            slot: Slot::single(crate::dock::AUDITION_PREVIEW),
            pace,
        },
    ));
    ui.label(
        RichText::new(format!("Picture for {}", p.name))
            .small()
            .weak(),
    );
}

/// Notes a rect for the tests (`noted`).
#[cfg(test)]
fn note(ui: &Ui, what: &str, rect: egui::Rect) {
    ui.data_mut(|d| d.insert_temp(egui::Id::new(("audition", what.to_string())), rect));
}

/// Where the window drew `what` (a test's).
#[cfg(test)]
pub(super) fn noted(ctx: &egui::Context, what: &str) -> Option<egui::Rect> {
    ctx.data(|d| d.get_temp(egui::Id::new(("audition", what.to_string()))))
}
