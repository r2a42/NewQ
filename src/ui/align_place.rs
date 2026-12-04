//! The alignment window's 3D part (`align::place`): when the displays
//! captured are projectors' on the 3D stage, place those projectors there
//! from what the camera saw. First the camera's own place: the stage's
//! screen corners are drawn on the camera's still as the camera would see
//! them from where NewQ thinks it is (the camera the stage keeps, else
//! `place::first_guess`); the operator drags four or more onto where those
//! corners really are (*These dots are right* takes them as they are), and
//! the camera is solved from them as a projector would be (`place::
//! solve_camera`), on this thread, only when they change. Then *Place the
//! projectors* (the app's "align-place" thread), the figures before and
//! after for each in words, and *Apply to the 3D stage* (`Action::
//! PlaceOnStage`: one undo step; refused when the stage changed since).
//! No 3D view: the still only, so no new preview.

use super::{Action, UiState, settings, stage_edit};
use crate::align::place::{self, CameraFix, Screens};
use crate::align::session::{Outcome, PlacedRun, Request};
use crate::show::Show;
use crate::stage3d::projector::LinePoint;
use egui::{Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::sync::Arc;

use super::align_ui::TITLE;

#[cfg(test)]
#[path = "align_place_tests.rs"]
mod tests;

/// What the section's controls are named (`stage_edit::note`).
pub(crate) const HEADING: &str = "Place the projectors on the 3D stage";
pub(crate) const DOTS_RIGHT: &str = "These dots are right";
pub(crate) const CLEAR: &str = "Clear the points";
pub(crate) const PLACE: &str = "Place the projectors";
pub(crate) const APPLY: &str = "Apply to the 3D stage";

const MATCHED: Color32 = Color32::from_rgb(255, 230, 0);
const GUESSED: Color32 = Color32::from_rgb(80, 220, 255);
/// How near a dot the pointer must be to take it (points).
const GRAB: f32 = 9.0;

/// The draft's key for a camera solve: its points, the picture's size, the
/// field of view entered and the screens' key.
pub(crate) fn camera_key(st: &UiState, screens_key: u64) -> u64 {
    let p = &st.align.place;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= u64::from(*x);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    eat(&crate::stage3d::projector::points_key(&p.camera.points, p.camera.pixels).to_le_bytes());
    eat(&p.fov.to_bits().to_le_bytes());
    eat(&screens_key.to_le_bytes());
    h
}

/// The camera the show keeps, if this NewQ can read it.
fn kept_camera(show: &Show) -> Option<&crate::stage3d::projector::AlignCamera> {
    show.stage3d.camera.as_ref().and_then(|c| c.known())
}

/// Set the draft up once per capture and show (`PlaceUi::set_up`, cleared
/// by the app when a capture is solved; setting the canvas again keeps it;
/// another show starts it again): the points the stage keeps for this
/// camera's picture, else none; the field of view kept.
fn set_up(show: &Show, st: &mut UiState, o: &Arc<Outcome>) {
    let epoch = st.show_epoch();
    if st.align.place.epoch != epoch {
        st.align.place = Default::default();
        st.align.place.epoch = epoch;
    }
    let p = &mut st.align.place;
    if p.set_up {
        return;
    }
    let pixels = (o.still.width, o.still.height);
    p.set_up = true;
    p.solved = None;
    p.placed = None;
    p.camera = match kept_camera(show) {
        Some(c) if c.pixels == pixels => c.clone(),
        _ => crate::stage3d::projector::AlignCamera {
            pixels,
            ..Default::default()
        },
    };
    p.fov = kept_camera(show)
        .and_then(|c| c.lens.as_ref())
        .map_or(place::DEFAULT_FOV, |l| place::fov_of(l.throw() as f64));
}

/// The screens, made again when the stage's shape changes or a model screen
/// is read: and their key.
fn screens(show: &Show, st: &mut UiState) -> (u64, Arc<Screens>) {
    // (Their geometry only: a name changed makes nothing again.)
    let key = place::placing_key(show, &[]) ^ st.stage.models.key().rotate_left(17);
    if let Some((k, s)) = &st.align.place.screens
        && *k == key
    {
        return (key, s.clone());
    }
    let scene = show.stage3d.scene(show, None, &st.stage.models);
    let s = Arc::new(Screens::of(&scene));
    st.align.place.screens = Some((key, s.clone()));
    (key, s)
}

/// Where NewQ thinks the camera is before it is solved: the one the stage
/// keeps, else the first guess, with the field of view entered.
fn guess(show: &Show, st: &UiState, screens: &Screens, pixels: (u32, u32)) -> Option<CameraFix> {
    let kept = kept_camera(show).and_then(|c| CameraFix::kept(c, pixels));
    let mut g = kept.or_else(|| place::first_guess(&show.stage3d, screens, pixels))?;
    g.lens.throw = place::throw_for_fov(st.align.place.fov);
    Some(g)
}

/// The placed projectors in the window, if they are for the camera as it is
/// solved now, this show and the stage as it is: what is shown and applied.
pub(crate) fn current_run(show: &Show, st: &UiState) -> Result<Arc<PlacedRun>, &'static str> {
    let run = st.align.place.placed.clone().ok_or("")?;
    let ids: Vec<_> = run.placed.iter().map(|p| p.id).collect();
    if run.epoch != st.show_epoch() || st.align.epoch != st.show_epoch() {
        Err("Another show has been opened since: it can't be applied to it.")
    } else if run.stage_key != place::placing_key(show, &ids) {
        Err(
            "A screen of the 3D stage, or a projector placed, has changed since they were \
             placed: place them again.",
        )
    } else if !matches!(&st.align.place.solved, Some((k, Ok(_))) if *k == run.camera_key) {
        // (A dot moved or the field of view changed since: not shown.)
        Err("")
    } else {
        Ok(run)
    }
}

/// The 3D part of the result, when a captured display is a projector's on
/// the stage.
pub(super) fn section(
    ui: &mut Ui,
    show: &Show,
    st: &mut UiState,
    o: &Arc<Outcome>,
    actions: &mut Vec<Action>,
) {
    let targets = place::targets(show, &o.stage);
    if targets.is_empty() {
        return;
    }
    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new(HEADING).strong());
    if st.align.epoch != st.show_epoch() {
        settings::warning(
            ui,
            "Another show has been opened since this was captured: its projectors can't be \
             placed from it.",
        );
        return;
    }
    set_up(show, st, o);
    let (screens_key, screens) = screens(show, st);
    let names: Vec<&str> = targets.iter().map(|t| t.projector.name.as_str()).collect();
    ui.label(
        RichText::new(format!(
            "NewQ works out where {} stand{} and {} lens from what the camera saw. First the \
             camera's own place: drag the dots (the screens' corners, where the camera would \
             see them from where NewQ thinks it is) onto those corners in its picture, four or \
             more. Six or more, on screens turned different ways, give its field of view too. \
             (Tried only in simulation.)",
            names.join(", "),
            if names.len() == 1 { "s" } else { "" },
            if names.len() == 1 {
                "its"
            } else {
                "each one's"
            },
        ))
        .weak()
        .small(),
    );
    if screens.is_empty() {
        settings::warning(ui, "The 3D stage has no screens for the camera to see.");
        return;
    }
    let pixels = (o.still.width, o.still.height);
    let Some(guessed) = guess(show, st, &screens, pixels) else {
        return;
    };
    let corners = place::stage_corners(&show.stage3d, &|s| {
        super::stage_lineup::corners(s, &st.stage.models)
    });
    // The picture first: a dot let go this frame is solved this frame.
    let shown = match &st.align.place.solved {
        Some((_, Ok(cs))) => cs.camera,
        _ => guessed,
    };
    picture(ui, show, st, o, &shown, &corners);
    // Solved again only when the points, the field of view or the screens
    // changed, and not while a dot is being dragged.
    let key = camera_key(st, screens_key);
    let on = st.align.place.camera.points.iter().filter(|p| p.on).count();
    if on < crate::calib::POSE_POINTS {
        st.align.place.solved = None;
    } else if st.align.place.dragging.is_none()
        && st
            .align
            .place
            .solved
            .as_ref()
            .is_none_or(|(k, _)| *k != key)
    {
        let r = place::solve_camera(&show.stage3d, &st.align.place.camera, pixels, &guessed);
        st.align.place.solves += 1;
        st.align.place.solved = Some((key, r));
    }
    let camera = match &st.align.place.solved {
        Some((_, Ok(cs))) => cs.camera,
        _ => guessed,
    };
    ui.horizontal(|ui| {
        ui.label("Field of view across");
        let mut fov = st.align.place.fov;
        let r = ui.add(
            egui::DragValue::new(&mut fov)
                .range(10.0..=170.0)
                .speed(0.2)
                .fixed_decimals(1)
                .suffix("°"),
        );
        stage_edit::note(ui, &format!("{TITLE} ▸ Field of view"), &r);
        if r.changed() {
            st.align.place.fov = fov;
        }
        let r = ui.button(DOTS_RIGHT).on_hover_text(
            "Take every dot in the picture as matched where it is (when the camera is where \
             NewQ thinks: the stage keeps where it was found last time)",
        );
        stage_edit::note(ui, &format!("{TITLE} ▸ {DOTS_RIGHT}"), &r);
        if r.clicked() {
            let p = &mut st.align.place;
            p.camera.points =
                place::dots_as_drawn(&show.stage3d, &camera, &corners, &p.camera.points);
        }
        let r = ui.button(CLEAR);
        stage_edit::note(ui, &format!("{TITLE} ▸ {CLEAR}"), &r);
        if r.clicked() {
            st.align.place.camera.points.clear();
        }
    });
    points_grid(ui, show, st, &corners);
    match &st.align.place.solved {
        None => {
            ui.label(
                RichText::new(format!(
                    "{on} of at least four corners matched in the camera's picture."
                ))
                .weak(),
            );
        }
        Some((_, Ok(cs))) => {
            ui.label(cs.words());
        }
        Some((_, Err(r))) => settings::warning(ui, &place::camera_refusal_words(r)),
    }
    let ready = matches!(st.align.place.solved, Some((_, Ok(_))));
    let placing = st.align.place.placing;
    ui.horizontal(|ui| {
        let r = ui
            .add_enabled(ready, egui::Button::new(PLACE))
            .on_hover_text("Work out where each projector stands from what the camera saw")
            .on_disabled_hover_text("Match the camera's place first");
        stage_edit::note(ui, &format!("{TITLE} ▸ {PLACE}"), &r);
        if r.clicked() {
            // (One under way is stopped and this one started.)
            st.align.place.note = None;
            st.align.request = Some(Request::Place);
        }
        if placing {
            ui.spinner();
            ui.label("Working out where each stands…");
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
    });
    if let Some(n) = &st.align.place.note {
        settings::warning(ui, n);
    }
    if placing {
        return;
    }
    let run = match current_run(show, st) {
        Ok(run) => run,
        Err(why) => {
            if !why.is_empty() {
                settings::warning(ui, why);
            }
            return;
        }
    };
    for pl in &run.placed {
        match &pl.result {
            Ok(_) => {
                ui.label(pl.words());
            }
            Err(_) => settings::warning(ui, &pl.words()),
        }
    }
    let none = run.placed.iter().all(|p| p.result.is_err());
    if none {
        settings::warning(ui, "No projector could be placed.");
    }
    let r = ui
        .add_enabled(!none, egui::Button::new(RichText::new(APPLY).strong()))
        .on_hover_text(
            "Move each projector placed to where it was found, with its lens, and keep the \
             camera's place for next time (one step to undo)",
        );
    stage_edit::note(ui, &format!("{TITLE} ▸ {APPLY}"), &r);
    if r.clicked() {
        actions.push(Action::PlaceOnStage);
    }
}

/// The corner `c` is (its screen and place) among the draft's points.
fn matched(st: &UiState, c: &LinePoint) -> Option<usize> {
    st.align
        .place
        .camera
        .points
        .iter()
        .position(|p| p.surface == c.surface && p.at == c.at)
}

/// A corner's name: its screen's and its number there.
fn corner_name(show: &Show, corners: &[LinePoint], c: &LinePoint) -> String {
    let screen = c
        .surface
        .and_then(|s| show.stage3d.surface(s))
        .map_or("The room", |s| s.name.as_str());
    let n = corners
        .iter()
        .filter(|o| o.surface == c.surface)
        .position(|o| o.at == c.at)
        .map_or(0, |i| i + 1);
    format!("{screen}, corner {n}")
}

/// The camera's still, the corners on it: matched ones where they were put
/// (numbered), the rest where the camera would see them. A drag takes the
/// dot nearest where it starts (so dots on top of each other can all be
/// moved); the camera is solved when it is let go.
fn picture(
    ui: &mut Ui,
    show: &Show,
    st: &mut UiState,
    o: &Arc<Outcome>,
    camera: &CameraFix,
    corners: &[LinePoint],
) {
    let key = egui::Id::new("align_place_still");
    let stamp = Arc::as_ptr(o) as usize;
    let kept: Option<(usize, egui::TextureHandle)> = ui.data(|d| d.get_temp(key));
    let tex = match kept {
        Some((k, t)) if k == stamp => t,
        _ => {
            let t = super::align_ui::texture_of(ui.ctx(), "align place", &o.still, 960, None, None);
            ui.data_mut(|d| d.insert_temp(key, (stamp, t.clone())));
            t
        }
    };
    let (cw, ch) = (o.still.width as f32, o.still.height as f32);
    let width = ui.available_width().min(720.0);
    let size = Vec2::new(width, width * ch / cw.max(1.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    // One drag over the whole picture (and a dot's reach round it).
    let area = rect.expand(GRAB);
    let drag = ui.interact(area, ui.id().with("align_place_drag"), Sense::drag());
    let painter = ui.painter_at(area);
    painter.image(
        tex.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    stage_edit::note_rect(ui, &format!("{TITLE} ▸ The camera's picture"), rect);
    let to_screen = |p: [f64; 2]| {
        Pos2::new(
            rect.min.x + p[0] as f32 / cw * rect.width(),
            rect.min.y + p[1] as f32 / ch * rect.height(),
        )
    };
    let from_screen = |p: Pos2| {
        [
            (super::within(p.x, rect.min.x, rect.max.x) - rect.min.x) / rect.width() * cw,
            (super::within(p.y, rect.min.y, rect.max.y) - rect.min.y) / rect.height() * ch,
        ]
    };
    // Where each corner's dot is.
    let dots: Vec<Option<Pos2>> = corners
        .iter()
        .map(|c| {
            let at = match matched(st, c) {
                Some(i) => {
                    let p = st.align.place.camera.points[i].pixel;
                    Some(to_screen([p[0] as f64, p[1] as f64]))
                }
                None => crate::calib::to_room(&show.stage3d, c)
                    .and_then(|r| camera.project(r))
                    .map(to_screen),
            };
            at.filter(|a| area.contains(*a))
        })
        .collect();
    if drag.drag_started()
        && let Some(from) = drag.interact_pointer_pos()
    {
        st.align.place.dragging = dots
            .iter()
            .enumerate()
            .filter_map(|(k, d)| d.map(|d| (k, d.distance(from))))
            .filter(|(_, d)| *d <= GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k);
    }
    if let Some(k) = st.align.place.dragging
        && let Some(c) = corners.get(k)
        && drag.dragged()
        && let Some(pointer) = drag.interact_pointer_pos()
    {
        let pixel = from_screen(pointer);
        match matched(st, c) {
            Some(i) => st.align.place.camera.points[i].pixel = pixel,
            None => st
                .align
                .place
                .camera
                .points
                .push(LinePoint { pixel, ..c.clone() }),
        }
    }
    if !drag.dragged() {
        st.align.place.dragging = None;
    }
    let hover = drag.hover_pos();
    for (k, c) in corners.iter().enumerate() {
        let Some(at) = dots[k] else {
            continue;
        };
        stage_edit::note_rect(
            ui,
            &format!("{TITLE} ▸ {}", corner_name(show, corners, c)),
            Rect::from_center_size(at, Vec2::splat(GRAB * 2.0)),
        );
        let near =
            st.align.place.dragging == Some(k) || hover.is_some_and(|h| h.distance(at) <= GRAB);
        let r = if near { 6.5 } else { 5.0 };
        match matched(st, c) {
            Some(i) => {
                painter.circle_filled(at, r, MATCHED);
                painter.text(
                    at + Vec2::new(8.0, -8.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!("{}", i + 1),
                    egui::FontId::proportional(13.0),
                    MATCHED,
                );
            }
            None => {
                painter.circle_stroke(at, r, Stroke::new(2.0, GUESSED));
            }
        }
    }
    if corners.is_empty() {
        settings::warning(ui, "The 3D stage's screens have no corners to match.");
    }
}

/// The matched points: number, corner, place in the picture, error, Remove.
fn points_grid(ui: &mut Ui, show: &Show, st: &mut UiState, corners: &[LinePoint]) {
    if st.align.place.camera.points.is_empty() {
        return;
    }
    let residuals = match &st.align.place.solved {
        Some((_, Ok(cs))) => cs.solution.residuals.clone(),
        _ => Vec::new(),
    };
    let mut remove = None;
    let n = st.align.place.camera.points.len();
    // (A curved screen has many corners: the list folds away when long.)
    egui::CollapsingHeader::new(format!("The camera's points ({n})"))
        .id_salt(("align_place_points_list", n > 8))
        .default_open(n <= 8)
        .show(ui, |ui| {
            egui::Grid::new("align_place_points")
                .num_columns(4)
                .spacing([12.0, 2.0])
                .show(ui, |ui| {
                    for (i, p) in st.align.place.camera.points.iter().enumerate() {
                        ui.label(format!("{}", i + 1));
                        ui.label(corner_name(show, corners, p));
                        ui.label(match residuals.get(i).copied().flatten() {
                            Some(e) => {
                                format!("({:.0}, {:.0}) px, {e:.1} px off", p.pixel[0], p.pixel[1])
                            }
                            None => format!("({:.0}, {:.0}) px", p.pixel[0], p.pixel[1]),
                        });
                        let r = ui.small_button("Remove");
                        stage_edit::note(ui, &format!("{TITLE} ▸ Remove point {}", i + 1), &r);
                        if r.clicked() {
                            remove = Some(i);
                        }
                        ui.end_row();
                    }
                });
        });
    if let Some(i) = remove {
        st.align.place.camera.points.remove(i);
    }
}

/// Apply (`Action::PlaceOnStage`): the projectors placed, written into the
/// show, when they are current (`current_run`: this show, the camera as
/// solved now, the stage as it was). The words go in the window.
pub(crate) fn apply(show: &mut Show, st: &mut UiState) {
    let run = match current_run(show, st) {
        Ok(run) => run,
        Err(why) => {
            if !why.is_empty() {
                st.align.place.note = Some(why.to_string());
            }
            return;
        }
    };
    match place::apply(show, &run.camera, &run.placed) {
        Ok(words) => {
            let words = format!(
                "{words} So does \u{201c}{}\u{201d} under {}.",
                super::stage_lineup::BACK,
                settings::STAGE_PROJECTORS.path()
            );
            log::info!("align: {words}");
            st.align.applied = Some(words);
            st.align.place.placed = None;
            st.align.place.solved = None;
        }
        Err(e) => {
            log::warn!("align: {e}");
            st.align.applied = Some(e);
        }
    }
}
