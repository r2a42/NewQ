//! Sound placed in the room, in the window (`show::room`): an audio output's
//! speakers (a table and a plan seen from above where they are dragged), a
//! bus's *Placed in the room*, a cue's place on such a bus (numbers and a
//! plan where its dot is dragged), and a fade cue's move to a place. The
//! plan shows the sounds playing where they are now, as often as the preview
//! governor lets it (`preview_pace`, `PreviewId::Other("room plan", …)`).
//!
//! The plan is seen from above: x across, z deep (down the page, towards
//! the audience), in metres, the 3D stage's own; a speaker's height (y) is
//! in the table.

use super::audio_buses::note_control;
use super::{UiState, settings};
use crate::show::{AudioBus, Panning, Place, PlaceTarget, Placed, Speaker, room::MAX_SPEAKERS};
use egui::{Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, vec2};

const SPEAKER: Color32 = Color32::from_rgb(110, 200, 255);
const SOUND: Color32 = Color32::from_rgb(255, 190, 70);
const TARGET: Color32 = Color32::from_rgb(140, 230, 140);
const GHOST: Color32 = Color32::from_rgb(150, 150, 160);

/// How a point on the plan is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    Speaker,
    /// A sound playing, where it is now.
    Sound,
    /// A sound's own place (dragged on the cue page).
    Own,
    /// Where a fade moves a sound to (dragged on the fade cue's page).
    Target,
    /// Where a sound starts (on a fade cue's page: the target's own place).
    Ghost,
}

/// A point on the plan.
#[derive(Clone, Debug)]
pub(super) struct PlanPoint {
    pub at: [f32; 3],
    pub spread: f32,
    pub label: String,
    pub mark: Mark,
    pub movable: bool,
}

/// The size of a speaker's square and a sound's dot, and how near a pointer
/// must be to take one.
const DOT: f32 = 6.0;

/// The plan: `points` drawn seen from above, the movable ones dragged (x and
/// z), and a click on the plan away from them takes the first movable one
/// there. True when one moved. `tag` names it and its points for the tests
/// ("{tag} ▸ plan", "{tag} ▸ {label}").
pub(super) fn plan(ui: &mut Ui, tag: &str, points: &mut [PlanPoint]) -> bool {
    let width = ui.available_width().clamp(220.0, 520.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, width * 0.6), Sense::click());
    note_control(ui, &format!("{tag} ▸ plan"), &response);
    let id = egui::Id::new(("room_plan", tag));
    // The view: every point and the middle of the room, with a metre round
    // them; kept as it was while something is being dragged, so what is
    // dragged doesn't run away from the pointer.
    let dragging = ui
        .ctx()
        .dragged_id()
        .is_some_and(|d| (0..points.len()).any(|i| d == id.with(i)));
    let bounds = if dragging {
        ui.data(|d| d.get_temp::<[f32; 4]>(id))
    } else {
        None
    }
    .unwrap_or_else(|| view_of(points));
    ui.data_mut(|d| d.insert_temp(id, bounds));
    let [x0, z0, x1, z1] = bounds;
    let k = (rect.width() / (x1 - x0)).min(rect.height() / (z1 - z0));
    let k = if k.is_finite() && k > 0.0 { k } else { 1.0 };
    let pad = vec2(
        (rect.width() - (x1 - x0) * k) / 2.0,
        (rect.height() - (z1 - z0) * k) / 2.0,
    );
    let to_screen = |x: f32, z: f32| rect.min + pad + vec2((x - x0) * k, (z - z0) * k);
    let to_room = |p: Pos2| {
        let v = p - rect.min - pad;
        (x0 + v.x / k, z0 + v.y / k)
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, Color32::from_rgb(22, 24, 28));
    // A line every metre (every five when that is too close).
    let step = if k >= 12.0 { 1.0 } else { 5.0 };
    let grid = Stroke::new(1.0, Color32::from_rgb(38, 41, 48));
    let mut x = (x0 / step).ceil() * step;
    while x <= x1 {
        let a = to_screen(x, z0);
        painter.line_segment([a, pos(a.x, rect.max.y)], grid);
        x += step;
    }
    let mut z = (z0 / step).ceil() * step;
    while z <= z1 {
        let a = to_screen(x0, z);
        painter.line_segment([a, pos(rect.max.x, a.y)], grid);
        z += step;
    }
    // The room's 0, 0, and which way the stage is.
    let o = to_screen(0.0, 0.0);
    let axis = Stroke::new(1.0, Color32::from_rgb(70, 75, 88));
    painter.line_segment([o - vec2(8.0, 0.0), o + vec2(8.0, 0.0)], axis);
    painter.line_segment([o - vec2(0.0, 8.0), o + vec2(0.0, 8.0)], axis);
    painter.text(
        rect.min + vec2(6.0, 4.0),
        egui::Align2::LEFT_TOP,
        "Seen from above · stage ↑ · x across, z deep (m)",
        egui::FontId::proportional(10.0),
        Color32::from_rgb(120, 125, 135),
    );
    let mut moved = false;
    let mut taken = false;
    let dragged = ui
        .ctx()
        .dragged_id()
        .and_then(|d| (0..points.len()).find(|i| d == id.with(*i)));
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let grab = dragged.or_else(|| {
        let at = pointer?;
        points
            .iter()
            .enumerate()
            .filter(|(_, p)| p.movable && p.at.iter().all(|v| v.is_finite()))
            .map(|(i, p)| (i, (to_screen(p.at[0], p.at[2]) - at).length()))
            .filter(|(_, d)| *d <= DOT * 1.5 * 1.42)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    });
    for (i, p) in points.iter_mut().enumerate() {
        if !p.at.iter().all(|v| v.is_finite()) {
            continue;
        }
        let at = to_screen(p.at[0], p.at[2]);
        let colour = match p.mark {
            Mark::Speaker => SPEAKER,
            Mark::Sound | Mark::Own => SOUND,
            Mark::Target => TARGET,
            Mark::Ghost => GHOST,
        };
        if p.spread.is_finite() && p.spread > 0.0 && p.mark != Mark::Speaker {
            painter.circle_stroke(
                at,
                (p.spread * k).min(rect.width()),
                Stroke::new(1.0, colour.gamma_multiply(0.5)),
            );
        }
        match p.mark {
            Mark::Speaker => {
                painter.rect_filled(
                    Rect::from_center_size(at, vec2(DOT * 2.0, DOT * 2.0)),
                    2.0,
                    colour,
                );
            }
            Mark::Ghost => {
                painter.circle_stroke(at, DOT, Stroke::new(1.5, colour));
            }
            _ => {
                painter.circle_filled(at, DOT, colour);
            }
        }
        painter.text(
            at + vec2(DOT + 3.0, -DOT - 1.0),
            egui::Align2::LEFT_BOTTOM,
            &p.label,
            egui::FontId::proportional(11.0),
            colour,
        );
        if !p.movable {
            continue;
        }
        // Points stacked on one another: the one being dragged, else the
        // one nearest the pointer, takes it; the others only note where they are.
        let sense = if grab == Some(i) {
            Sense::drag()
        } else {
            Sense::hover()
        };
        let r = ui.interact(
            Rect::from_center_size(at, vec2(DOT * 3.0, DOT * 3.0)),
            id.with(i),
            sense,
        );
        note_control(ui, &format!("{tag} ▸ {}", p.label), &r);
        if r.hovered() || r.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if r.dragged() {
            let d = r.drag_delta() / k;
            if d != egui::Vec2::ZERO {
                // (Not rounded: a slow drag's small steps add up.)
                p.at[0] += d.x;
                p.at[2] += d.y;
                moved = true;
            }
        }
        taken |= r.dragged() || r.drag_stopped();
    }
    // A click on the plan itself: the first movable point goes there.
    if !taken
        && response.clicked()
        && let Some(at) = response.interact_pointer_pos()
        && let Some(p) = points
            .iter_mut()
            .find(|p| p.movable && p.mark != Mark::Speaker)
    {
        let (x, z) = to_room(at);
        p.at[0] = round_cm(x);
        p.at[2] = round_cm(z);
        moved = true;
    }
    moved
}

fn pos(x: f32, y: f32) -> Pos2 {
    Pos2::new(x, y)
}

fn round_cm(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

/// The part of the room the plan shows: every point (and 0, 0), a metre round
/// them, at least 4 m each way. [x0, z0, x1, z1].
fn view_of(points: &[PlanPoint]) -> [f32; 4] {
    let mut b = [-2.0f32, -2.0, 2.0, 2.0];
    for p in points {
        let (x, z) = (p.at[0], p.at[2]);
        if x.is_finite() && z.is_finite() && x.abs() < 1e4 && z.abs() < 1e4 {
            b = [b[0].min(x), b[1].min(z), b[2].max(x), b[3].max(z)];
        }
    }
    [b[0] - 1.0, b[1] - 1.0, b[2] + 1.0, b[3] + 1.0]
}

/// The sounds playing now (cue label, where), as often as the governor lets
/// the plan `n` be drawn anew (else the last ones it was given).
pub(super) fn live_sounds(
    ui: &Ui,
    st: &UiState,
    n: u32,
    now: impl FnOnce() -> Vec<(String, Place)>,
) -> Vec<(String, Place)> {
    governed(ui, st, ("room plan", n), now, |v| !v.is_empty())
}

/// Where the selected cue's sound is now (`Engine::place_now`), as often as
/// the governor lets the cue page's plan be drawn anew.
pub(super) fn live_place(
    ui: &Ui,
    st: &UiState,
    cue: crate::show::CueId,
    now: impl FnOnce() -> Option<Place>,
) -> Option<Place> {
    // (Kept by the cue: another cue selected never shows this one's.)
    governed(ui, st, ("cue place", cue.0 as u32), now, Option::is_some)
}

/// Note that output `id`'s plan was drawn this frame (it is open).
fn note_open(ui: &Ui, id: u64) {
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|d| d.insert_temp(egui::Id::new(("speakers_open", id)), pass));
}

/// Whether output `id`'s plan was drawn last frame (its section is open):
/// a closed one's sounds aren't asked for, nor the window drawn again for them.
pub(super) fn plan_open(ui: &Ui, id: u64) -> bool {
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data(|d| d.get_temp::<u64>(egui::Id::new(("speakers_open", id))))
        .is_some_and(|p| p + 1 >= pass)
}

/// What a live plan shows: asked for anew (`now`) only when the preview
/// governor lets plan `id` draw (else the last answer), and the window drawn
/// again at the governor's pace while it moves, slowly while it stands
/// (`live`: there is something to watch), not at all while paused.
fn governed<T: Clone + PartialEq + Send + Sync + 'static>(
    ui: &Ui,
    st: &UiState,
    id: (&'static str, u32),
    now: impl FnOnce() -> T,
    live: impl Fn(&T) -> bool,
) -> T {
    let budget = st.preview_budget(crate::preview_pace::PreviewId::Other(id.0, id.1));
    let key = egui::Id::new(("room_live", id.0, id.1));
    let kept: Option<T> = ui.data(|d| d.get_temp(key));
    let (fresh, moved) = match kept {
        Some(k) if !budget.draw => (k, false),
        kept => {
            let v = now();
            let moved = kept.as_ref() != Some(&v);
            ui.data_mut(|d| d.insert_temp(key, v.clone()));
            (v, moved)
        }
    };
    if live(&fresh) && !budget.paused {
        let least = std::time::Duration::from_millis(if moved { 33 } else { 250 });
        ui.ctx().request_repaint_after(budget.every.max(least));
    }
    fresh
}

/// An audio output's speakers: a table (channel, name, x, y up, z) and the
/// plan where they are dragged, with the sounds placed on it playing now.
/// `tag` is its name for the tests ("Audio 1").
pub(super) fn speakers_editor(
    ui: &mut Ui,
    tag: &str,
    speakers: &mut Vec<Speaker>,
    channels: usize,
    sounds: &[(String, Place)],
    output: u64,
) {
    note_open(ui, output);
    ui.label(
        RichText::new(
            "Each speaker is one of the device's channels, placed in the room (metres; the 3D \
             stage's own: x across, y up, z deep). A bus placed in the room pans its cues over \
             them by where they are.",
        )
        .weak()
        .small(),
    );
    let mut remove = None;
    if !speakers.is_empty() {
        egui::Grid::new(("speakers", tag))
            .num_columns(6)
            .spacing([6.0, 3.0])
            .show(ui, |ui| {
                for h in ["Channel", "Name", "x", "y (up)", "z", ""] {
                    ui.label(RichText::new(h).small().weak());
                }
                ui.end_row();
                let most = channels.clamp(1, MAX_SPEAKERS) as u16;
                for (i, s) in speakers.iter_mut().enumerate() {
                    let n = i + 1;
                    let mut ch = s.channel.saturating_add(1);
                    let top = most.max(ch);
                    let r = ui.add(egui::DragValue::new(&mut ch).range(1..=top));
                    note_control(ui, &format!("{tag} ▸ speaker {n} ▸ Channel"), &r);
                    s.channel = ch.saturating_sub(1);
                    let missing = usize::from(s.channel) >= channels;
                    let r = ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(70.0));
                    note_control(ui, &format!("{tag} ▸ speaker {n} ▸ Name"), &r);
                    for (k, axis) in ["x", "y", "z"].iter().enumerate() {
                        let mut v = s.at[k];
                        if !v.is_finite() {
                            v = 0.0;
                        }
                        let r = ui.add(
                            egui::DragValue::new(&mut v)
                                .speed(0.05)
                                .range(-500.0..=500.0)
                                .max_decimals(2)
                                .suffix(" m"),
                        );
                        note_control(ui, &format!("{tag} ▸ speaker {n} ▸ {axis}"), &r);
                        if r.changed() {
                            s.at[k] = v;
                        }
                    }
                    ui.horizontal(|ui| {
                        let r = ui.small_button("Remove");
                        note_control(ui, &format!("{tag} ▸ speaker {n} ▸ Remove"), &r);
                        if r.clicked() {
                            remove = Some(i);
                        }
                        if missing {
                            let r = ui
                                .label(
                                    RichText::new(format!("⚠ the device has {channels}"))
                                        .color(Color32::from_rgb(230, 180, 90))
                                        .small(),
                                )
                                .on_hover_text(
                                    "This speaker's channel isn't on the device: it plays \
                                     nothing, and is left out of the panning",
                                );
                            note_control(ui, &format!("{tag} ▸ speaker {n} ▸ missing"), &r);
                        }
                    });
                    ui.end_row();
                }
            });
    }
    if let Some(i) = remove {
        speakers.remove(i);
    }
    let r = ui.button("+ Add speaker");
    note_control(ui, &format!("{tag} ▸ + Add speaker"), &r);
    if r.clicked() && speakers.len() < MAX_SPEAKERS {
        speakers.push(new_speaker(speakers));
    }
    if speakers.is_empty() {
        return;
    }
    let mut points: Vec<PlanPoint> = speakers
        .iter()
        .map(|s| PlanPoint {
            at: s.at,
            spread: 0.0,
            label: speaker_label(s),
            mark: Mark::Speaker,
            movable: true,
        })
        .chain(sounds.iter().map(|(name, p)| PlanPoint {
            at: p.at,
            spread: p.spread,
            label: name.clone(),
            mark: Mark::Sound,
            movable: false,
        }))
        .collect();
    if plan(ui, tag, &mut points) {
        for (s, p) in speakers.iter_mut().zip(&points) {
            s.at = p.at;
        }
    }
}

/// How a speaker is named on the plan: its channel, and its name if it has one.
pub(super) fn speaker_label(s: &Speaker) -> String {
    if s.name.is_empty() {
        format!("{}", u32::from(s.channel) + 1)
    } else {
        format!("{} {}", u32::from(s.channel) + 1, s.name)
    }
}

/// The next speaker: on the first channel none has, round a ring 4 m across
/// at 2 m up, an eighth of the way on from the one before.
fn new_speaker(speakers: &[Speaker]) -> Speaker {
    let channel = (0..MAX_SPEAKERS as u16)
        .find(|c| speakers.iter().all(|s| s.channel != *c))
        .unwrap_or(0);
    // (Each ring of eight a metre and a half wider, so none lands on another.)
    let n = speakers.len();
    let a = n as f32 * std::f32::consts::TAU / 8.0 - std::f32::consts::FRAC_PI_2;
    let r = 4.0 + 1.5 * (n / 8) as f32;
    Speaker {
        channel,
        at: [round_cm(r * a.cos()), 2.0, round_cm(r * a.sin())],
        name: String::new(),
    }
}

/// A bus's *Placed in the room* and how it pans. `speakers`: how many its
/// audio output has.
pub(super) fn bus_placement(ui: &mut Ui, tag: &str, b: &mut AudioBus, speakers: usize) {
    let mut on = b.placed.is_some();
    let r = ui
        .checkbox(&mut on, "Placed in the room")
        .on_hover_text("Each cue sent to it has a place in the room, and is panned over its audio output's speakers by where they are");
    note_control(ui, &format!("{tag} ▸ Placed in the room"), &r);
    if on != b.placed.is_some() {
        b.placed = on.then(Placed::default);
    }
    let Some(p) = &mut b.placed else { return };
    ui.horizontal(|ui| {
        ui.label("Panning");
        let r = egui::ComboBox::from_id_salt(("bus_panning", b.id.0))
            .selected_text(p.panning.label())
            .show_ui(ui, |ui| {
                for k in Panning::ALL {
                    let r = ui.selectable_value(&mut p.panning, k, k.label());
                    note_control(ui, &format!("{tag} ▸ Panning ▸ {}", k.label()), &r);
                }
            });
        note_control(ui, &format!("{tag} ▸ Panning"), &r.response);
        if matches!(p.panning, Panning::Dbap | Panning::Other(_)) {
            ui.label("Rolloff");
            let mut v = if p.rolloff_db.is_finite() {
                p.rolloff_db
            } else {
                6.0
            };
            let r = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .range(1.0..=24.0)
                        .speed(0.1)
                        .suffix(" dB a doubling"),
                )
                .on_hover_text("How much quieter a speaker is each time it is twice as far from the sound (6 dB: as in the open air)");
            note_control(ui, &format!("{tag} ▸ Rolloff"), &r);
            if r.changed() {
                p.rolloff_db = v;
            }
        }
    });
    let words = match p.panning {
        Panning::Vbap => {
            "By direction: from the middle of the speakers, between the two or three \
             around the sound (a ring, a dome). Best with the audience in the middle."
        }
        _ => {
            "By distance: the speakers nearest the sound are loudest, for any layout \
             (speakers hung wherever the rig allows). The spread blurs it over more."
        }
    };
    ui.label(RichText::new(words).weak().small());
    if speakers == 0 {
        ui.label(
            RichText::new(format!(
                "Its audio output has no speakers placed ({}): it plays as an ordinary bus \
                 until it has.",
                settings::path(super::SettingsPage::Audio, None)
            ))
            .color(Color32::from_rgb(230, 180, 90))
            .small(),
        );
    }
}

/// A cue's place on a bus placed in the room: numbers, and the plan of its
/// bus's speakers where its dot is dragged (`now`: where it is playing now,
/// when a fade has moved it).
pub(super) fn place_editor(
    ui: &mut Ui,
    place: &mut Option<Place>,
    speakers: &[Speaker],
    now: Option<Place>,
) {
    let mut p = place.unwrap_or_default();
    let before = p;
    ui.vertical(|ui| {
        ui.horizontal_wrapped(|ui| {
            for (k, axis) in ["x", "y", "z"].iter().enumerate() {
                ui.label(*axis);
                let r = ui.add(
                    egui::DragValue::new(&mut p.at[k])
                        .speed(0.05)
                        .range(-500.0..=500.0)
                        .max_decimals(2)
                        .suffix(" m"),
                );
                note_control(ui, &format!("Cue ▸ Place ▸ {axis}"), &r);
            }
            ui.label("Spread");
            let r = ui.add(
                egui::DragValue::new(&mut p.spread)
                    .speed(0.05)
                    .range(0.0..=50.0)
                    .max_decimals(2)
                    .suffix(" m"),
            );
            note_control(ui, "Cue ▸ Place ▸ Spread", &r);
        });
        let mut points: Vec<PlanPoint> = speakers
            .iter()
            .map(|s| PlanPoint {
                at: s.at,
                spread: 0.0,
                label: speaker_label(s),
                mark: Mark::Speaker,
                movable: false,
            })
            .collect();
        points.push(PlanPoint {
            at: p.at,
            spread: p.spread,
            label: "This cue".into(),
            mark: Mark::Own,
            movable: true,
        });
        if let Some(n) = now.filter(|n| n.at != p.at || n.spread != p.spread) {
            points.push(PlanPoint {
                at: n.at,
                spread: n.spread,
                label: "Now".into(),
                mark: Mark::Sound,
                movable: false,
            });
        }
        if plan(ui, "Cue ▸ Place", &mut points)
            && let Some(own) = points.iter().find(|q| q.mark == Mark::Own)
        {
            p.at = own.at;
        }
    });
    if p != before || place.is_some() {
        *place = Some(p);
    }
}

/// A fade cue's move of its target's sound: which parts move (a tick each:
/// x, y, z, spread), where to, and the plan of the target's speakers where
/// the place is dragged (`from`: the target's own place). Only what the user
/// changes is written: viewing a fade cue leaves it as it was.
pub(super) fn fade_place(ui: &mut Ui, target: &mut PlaceTarget, speakers: &[Speaker], from: Place) {
    let mut on = !target.is_empty();
    let r = ui
        .checkbox(&mut on, "Move its sound in the room")
        .on_hover_text(
            "Move the target's sound (a cue on a bus placed in the room) here over the duration",
        );
    note_control(ui, "Fade ▸ Move in the room", &r);
    if r.changed() {
        *target = if on {
            // Across the plan: x and z, from where the sound is.
            PlaceTarget {
                x: Some(from.at[0]),
                z: Some(from.at[2]),
                ..PlaceTarget::default()
            }
        } else {
            PlaceTarget::default()
        };
    }
    if target.is_empty() {
        return;
    }
    let own = from.parts();
    ui.horizontal_wrapped(|ui| {
        for (k, name) in ["x", "y", "z", "Spread"].iter().enumerate() {
            let part = match k {
                0 => &mut target.x,
                1 => &mut target.y,
                2 => &mut target.z,
                _ => &mut target.spread,
            };
            let mut set = part.is_some();
            let r = ui
                .checkbox(&mut set, *name)
                .on_hover_text("Ticked: the fade moves this; unticked: it is left where it is");
            note_control(ui, &format!("Fade ▸ Place ▸ {name} moves"), &r);
            if r.changed() {
                *part = set.then_some(own[k]);
            }
            let mut v = part.unwrap_or(own[k]);
            let range = if k == 3 { 0.0..=50.0 } else { -500.0..=500.0 };
            let r = ui.add_enabled(
                part.is_some(),
                egui::DragValue::new(&mut v)
                    .speed(0.05)
                    .range(range)
                    .max_decimals(2)
                    .suffix(" m"),
            );
            note_control(ui, &format!("Fade ▸ Place ▸ {name}"), &r);
            if r.changed() && part.is_some() {
                *part = Some(v);
            }
        }
    });
    let to = Place::from_parts([
        target.x.unwrap_or(own[0]),
        target.y.unwrap_or(own[1]),
        target.z.unwrap_or(own[2]),
        target.spread.unwrap_or(own[3]),
    ]);
    let mut points: Vec<PlanPoint> = speakers
        .iter()
        .map(|s| PlanPoint {
            at: s.at,
            spread: 0.0,
            label: speaker_label(s),
            mark: Mark::Speaker,
            movable: false,
        })
        .collect();
    points.push(PlanPoint {
        at: to.at,
        spread: to.spread,
        label: "To".into(),
        mark: Mark::Target,
        movable: true,
    });
    points.push(PlanPoint {
        at: from.at,
        spread: from.spread,
        label: "From".into(),
        mark: Mark::Ghost,
        movable: false,
    });
    if plan(ui, "Fade ▸ Place", &mut points) {
        // Dragged on the plan: x and z are what it moves.
        let at = points[speakers.len()].at;
        target.x = Some(at[0]);
        target.z = Some(at[2]);
    }
}

#[cfg(test)]
#[path = "room_audio_tests.rs"]
mod tests;
