//! The waveform editor on a sound's or a film's *Time & loops* tab: the
//! file's sound with the in and out points, slice markers and each slice's
//! plays, the level envelope, and a playhead while the cue plays; zoomed and
//! scrolled. What a click does is the editor's mode: *Trim* (the in and out
//! points, as before), *Slices* (click to add a marker, drag one, right-click
//! to take it away) or *Envelope* (click to add a point on the curve, drag one
//! in time and level, right-click to take it away).
//!
//! Undo: a press ends the edit before it (`Undo::pressed`), and a drag held
//! still is kept one step (`Undo::dragging`); `ui::draw` reads both.

use super::*;
use crate::media::slices::Envelope;
use crate::show::{ENVELOPE_MAX_DB, MIN_DB, SliceMarker};

/// The editor's height, in points.
const HEIGHT: f32 = 96.0;
/// How near (points) a marker or point must be to be taken by the pointer.
const GRAB: f32 = 7.0;
/// The most it zooms in: this many seconds across.
const LEAST_SPAN: f64 = 0.05;

/// What a click on the waveform does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Trim,
    Slices,
    Envelope,
}

impl Mode {
    const ALL: [Mode; 3] = [Mode::Trim, Mode::Slices, Mode::Envelope];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Trim => "In / out",
            Mode::Slices => "Slices",
            Mode::Envelope => "Envelope",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Mode::Trim => {
                "Drag the yellow ends to set the in and out points (a click moves the nearer)."
            }
            Mode::Slices => {
                "Click to add a slice marker, drag one to move it, right-click one to remove it."
            }
            Mode::Envelope => {
                "Click to add a level point on the line, drag one (time and level), right-click one to remove it."
            }
        }
    }
}

/// What is being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
    Trim(TrimHandle),
    Marker(usize),
    Point(usize),
}

/// The part of the file in sight: from `from`, `span` seconds across.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    from: f64,
    span: f64,
}

impl View {
    /// Kept inside the file and at least `LEAST_SPAN` across.
    fn kept(self, dur: f64) -> View {
        let span = within(self.span, LEAST_SPAN.min(dur), dur);
        View {
            from: within(self.from, 0.0, (dur - span).max(0.0)),
            span,
        }
    }

    /// Zoomed by `factor` (under 1 is in) about file time `at`.
    fn zoomed(self, factor: f64, at: f64, dur: f64) -> View {
        let span = self.span * factor;
        let k = if self.span > 0.0 {
            (at - self.from) / self.span
        } else {
            0.5
        };
        View {
            from: at - k * span,
            span,
        }
        .kept(dur)
    }
}

/// What `ui::draw` is told of an edit by the mouse, for undo.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Undo {
    /// A press began an edit this frame: the one before is a step of its own.
    pub pressed: bool,
    /// A drag is held: it stays one step, still or not.
    pub dragging: bool,
}

fn undo_id() -> egui::Id {
    egui::Id::new("wave_edit_undo")
}

/// Take what the editor said this frame (`ui::draw`, once a frame).
pub fn take_undo(ctx: &egui::Context) -> Undo {
    ctx.data_mut(|d| d.remove_temp::<Undo>(undo_id()))
        .unwrap_or_default()
}

fn note_undo(ctx: &egui::Context, f: impl FnOnce(&mut Undo)) {
    ctx.data_mut(|d| f(d.get_temp_mut_or_default::<Undo>(undo_id())));
}

/// The level of an envelope point as a height: `MIN_DB` at the bottom,
/// `ENVELOPE_MAX_DB` at the top.
fn db_to_y(db: f32, rect: egui::Rect) -> f32 {
    let k = (within(db, MIN_DB, ENVELOPE_MAX_DB) - MIN_DB) / (ENVELOPE_MAX_DB - MIN_DB);
    rect.bottom() - k * rect.height()
}

fn y_to_db(y: f32, rect: egui::Rect) -> f32 {
    let k = (rect.bottom() - y) / rect.height().max(1.0);
    let db = MIN_DB + k * (ENVELOPE_MAX_DB - MIN_DB);
    // To a tenth of a dB.
    (within(db, MIN_DB, ENVELOPE_MAX_DB) * 10.0).round() / 10.0
}

/// Add a slice marker at `t` (one play); its index. One already within a
/// millisecond is taken instead.
pub fn add_marker(m: &mut MediaCue, t: f64) -> usize {
    if let Some(i) = m
        .slice_markers
        .iter()
        .position(|s| (s.at - t).abs() < 0.001)
    {
        return i;
    }
    let i = m.slice_markers.partition_point(|s| s.at < t);
    m.slice_markers.insert(i, SliceMarker { at: t, plays: 1 });
    i
}

/// Move marker `i` to `t`, keeping them in order; where it is now.
pub fn move_marker(m: &mut MediaCue, i: usize, t: f64) -> usize {
    if i >= m.slice_markers.len() {
        return i;
    }
    let mut s = m.slice_markers.remove(i);
    s.at = t;
    let at = m.slice_markers.partition_point(|o| o.at < t);
    m.slice_markers.insert(at, s);
    at
}

/// Add an envelope point at `t` on the curve as it is (so adding one
/// changes nothing until it is dragged); its index.
pub fn add_point(m: &mut MediaCue, t: f64) -> usize {
    let db = Envelope::new(&m.envelope).map_or(0.0, |e| e.db(t));
    let mut a = crate::show::Animated {
        value: 0.0,
        keys: std::mem::take(&mut m.envelope),
    };
    let i = a.set_key(t, db);
    m.envelope = a.keys;
    i
}

/// Move envelope point `i` to `t` and `db`; where it is now.
pub fn move_point(m: &mut MediaCue, i: usize, t: f64, db: f32) -> usize {
    let mut a = crate::show::Animated {
        value: 0.0,
        keys: std::mem::take(&mut m.envelope),
    };
    let i = a.move_key(i, t, within(db, MIN_DB, ENVELOPE_MAX_DB));
    m.envelope = a.keys;
    i
}

/// The nearest of `xs` to `x` within `GRAB`.
fn nearest(xs: impl Iterator<Item = f32>, x: f32) -> Option<usize> {
    xs.enumerate()
        .map(|(i, p)| (i, (p - x).abs()))
        .filter(|(_, d)| *d <= GRAB)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

fn plays_words(plays: Option<u32>) -> String {
    match plays {
        None => "loop".into(),
        Some(n) => format!("×{n}"),
    }
}

/// The editor for `m` (the cue `cue_id`, which may be playing in `engine`).
pub fn editor(ui: &mut Ui, cue_id: CueId, ty: CueType, m: &mut MediaCue, engine: &mut Engine) {
    if m.file.as_os_str().is_empty() {
        ui.label(RichText::new("Choose a file").weak());
        return;
    }
    if m.sequence.is_some() {
        let words = if m.envelope.is_empty() {
            "An image sequence has no sound."
        } else {
            "An image sequence has no sound: its level envelope isn't played."
        };
        ui.label(RichText::new(words).weak().small());
        return;
    }
    let hint = match engine.probe_state(&m.file) {
        ProbeState::Ready(i) => i.duration,
        _ => None,
    };
    let ff = engine.ff.clone();
    let wave = match engine.waveforms.get(ff.as_ref(), &m.file, hint) {
        WaveState::Ready(w) => w.clone(),
        WaveState::Pending => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Reading the sound…").weak());
            });
            return;
        }
        WaveState::Failed(why) => {
            ui.label(RichText::new(format!("No waveform: {why}")).weak().small());
            return;
        }
    };
    let dur = hint.unwrap_or(wave.duration).max(0.001);
    // A loop of a file whose length isn't known goes round where the file
    // ends, which isn't known: the envelope can't follow it.
    if !m.envelope.is_empty() && m.loop_media && m.end.is_none() && hint.is_none() {
        ui.label(
            RichText::new(
                "The level envelope isn't played: this loop's file has no known length (set an out point).",
            )
            .small()
            .color(ui.visuals().warn_fg_color),
        );
    }
    let playhead = engine.file_place(cue_id, m);
    let mode_id = egui::Id::new(("wave_edit_mode", cue_id.0));
    let view_id = egui::Id::new(("wave_edit_view", cue_id.0));
    let mut mode: Mode = ui.data(|d| d.get_temp(mode_id)).unwrap_or_default();
    let mut view = ui
        .data(|d| d.get_temp::<(f64, f64)>(view_id))
        .map_or(
            View {
                from: 0.0,
                span: dur,
            },
            |(from, span)| View { from, span },
        )
        .kept(dur);
    ui.vertical(|ui| {
        ui.horizontal_wrapped(|ui| {
            for md in Mode::ALL {
                ui.selectable_value(&mut mode, md, md.label())
                    .on_hover_text(md.hint());
            }
            ui.separator();
            let mid = view.from + view.span / 2.0;
            if ui.small_button("−").on_hover_text("Zoom out").clicked() {
                view = view.zoomed(2.0, mid, dur);
            }
            if ui.small_button("+").on_hover_text("Zoom in (Ctrl + wheel over the waveform)").clicked() {
                view = view.zoomed(0.5, playhead.unwrap_or(mid), dur);
            }
            if ui.small_button("Fit").on_hover_text("The whole file").clicked() {
                view = View { from: 0.0, span: dur };
            }
            if mode == Mode::Slices
                && ui
                    .add_enabled(playhead.is_some(), egui::Button::new("Add at playhead").small())
                    .on_hover_text("A slice marker where the cue is playing now")
                    .clicked()
                && let Some(t) = playhead
            {
                add_marker(m, t);
                note_undo(ui.ctx(), |u| u.pressed = true);
            }
        });
        let width = ui.available_width().clamp(260.0, 900.0);
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(width, HEIGHT), Sense::click_and_drag());
        #[cfg(test)]
        ui.data_mut(|d| d.insert_temp(egui::Id::new("wave_edit_rect"), rect));
        let pos = resp.interact_pointer_pos();
        // Ctrl + wheel zooms about the pointer; the wheel sideways (or
        // Shift + wheel) scrolls when zoomed in.
        if resp.hovered() {
            let (scroll, zoom, hover) = ui.input(|i| {
                (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos())
            });
            if (zoom - 1.0).abs() > 1e-3
                && let Some(p) = hover
            {
                let at = view.from + f64::from((p.x - rect.left()) / rect.width()) * view.span;
                view = view.zoomed(1.0 / f64::from(zoom), at, dur);
            } else if scroll.x.abs() > 0.0 && view.span < dur {
                view = View {
                    from: view.from - f64::from(scroll.x / rect.width()) * view.span,
                    ..view
                }
                .kept(dur);
            }
        }
        let v = view;
        let to_t = move |x: f32| v.from + (f64::from(x - rect.left()) / f64::from(rect.width())) * v.span;
        let to_x = move |t: f64| rect.left() + ((t - v.from) / v.span) as f32 * rect.width();
        let grab_id = resp.id.with("grab");
        let t_now = |p: egui::Pos2| within(to_t(p.x), 0.0, dur);
        let mk_x: Vec<f32> = m.slice_markers.iter().map(|s| to_x(s.at)).collect();
        let pt_x: Vec<f32> = m.envelope.iter().map(|k| to_x(k.t)).collect();
        let pt_y: Vec<f32> = m.envelope.iter().map(|k| db_to_y(k.v, rect)).collect();
        let near_point = |p: egui::Pos2| {
            pt_x.iter()
                .zip(&pt_y)
                .enumerate()
                .map(|(i, (x, y))| (i, (egui::pos2(*x, *y) - p).length()))
                .filter(|(_, d)| *d <= GRAB + 2.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };
        // A right-click takes a marker or a point away.
        if resp.secondary_clicked()
            && let Some(p) = pos
        {
            match mode {
                Mode::Slices => {
                    if let Some(i) = nearest(mk_x.iter().copied(), p.x) {
                        m.slice_markers.remove(i);
                        note_undo(ui.ctx(), |u| u.pressed = true);
                    }
                }
                Mode::Envelope => {
                    if let Some(i) = near_point(p) {
                        m.envelope.remove(i);
                        note_undo(ui.ctx(), |u| u.pressed = true);
                    }
                }
                Mode::Trim => {}
            }
        }
        // A press takes what is under it, or adds one; a drag moves it.
        // (A drag is taken where it was pressed, not where it has got to.)
        let pressed_at = if resp.drag_started() {
            ui.input(|i| i.pointer.press_origin()).or(pos)
        } else {
            pos
        };
        if (resp.drag_started() || resp.clicked())
            && let Some(p) = pressed_at
        {
            let g = match mode {
                Mode::Trim => Some(Grab::Trim(nearest_handle(t_now(p), m.start, m.end, dur))),
                Mode::Slices => Some(Grab::Marker(
                    nearest(mk_x.iter().copied(), p.x).unwrap_or_else(|| add_marker(m, t_now(p))),
                )),
                Mode::Envelope => Some(Grab::Point(
                    near_point(p).unwrap_or_else(|| add_point(m, t_now(p))),
                )),
            };
            ui.memory_mut(|mem| mem.data.insert_temp(grab_id, g));
            note_undo(ui.ctx(), |u| u.pressed = true);
        }
        if (resp.dragged() || resp.clicked())
            && let Some(p) = pos
            && let Some(Some(g)) = ui.memory(|mem| mem.data.get_temp::<Option<Grab>>(grab_id))
        {
            let g = match g {
                Grab::Trim(h) => {
                    (m.start, m.end) = move_handle(h, t_now(p), m.start, m.end, dur);
                    g
                }
                Grab::Marker(i) if resp.dragged() => Grab::Marker(move_marker(m, i, t_now(p))),
                Grab::Point(i) if resp.dragged() => {
                    Grab::Point(move_point(m, i, t_now(p), y_to_db(p.y, rect)))
                }
                other => other,
            };
            ui.memory_mut(|mem| mem.data.insert_temp(grab_id, Some(g)));
            if resp.dragged() {
                note_undo(ui.ctx(), |u| u.dragging = true);
            }
        }
        if resp.drag_stopped() {
            ui.memory_mut(|mem| mem.data.insert_temp::<Option<Grab>>(grab_id, None));
        }

        // The picture.
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
        let (from, to) = (
            to_x(within(m.start, 0.0, dur)),
            to_x(within(m.end.unwrap_or(dur), 0.0, dur)),
        );
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(from.max(rect.left()), rect.top()),
                egui::pos2(to.min(rect.right()), rect.bottom()),
            ),
            0.0,
            ui.visuals().faint_bg_color,
        );
        let mid = rect.center().y;
        let half = rect.height() / 2.0 - 3.0;
        for px in 0..rect.width() as usize {
            let x = rect.left() + px as f32;
            let peak = wave.peak_between(to_t(x), to_t(x + 1.0)).sqrt();
            let h = (peak * half).max(0.5);
            let color = if x >= from && x <= to {
                PLAYING.gamma_multiply(1.4)
            } else {
                ui.visuals().weak_text_color().gamma_multiply(0.5)
            };
            painter.line_segment(
                [egui::pos2(x + 0.5, mid - h), egui::pos2(x + 0.5, mid + h)],
                Stroke::new(1.0, color),
            );
        }
        // The slices: a marker at each end, the plays of each slice at its top.
        let plan = m.slice_plan(Some(dur), ty == CueType::Audio);
        let slice_color = egui::Color32::from_rgb(255, 140, 60);
        if let Some(plan) = &plan
            && !m.slice_markers.is_empty()
        {
            for s in &plan.slices {
                let (a, b) = (to_x(s.from), to_x(s.to));
                if b < rect.left() || a > rect.right() {
                    continue;
                }
                // On a dark tab of its own, so the waveform and the envelope
                // don't hide it.
                let galley = painter.layout_no_wrap(
                    plays_words(s.plays),
                    egui::FontId::proportional(14.0),
                    slice_color,
                );
                let mid = ((a + b) / 2.0).clamp(rect.left() + 14.0, rect.right() - 14.0);
                let tab = egui::Rect::from_center_size(
                    egui::pos2(mid, rect.top() + 4.0 + galley.size().y / 2.0),
                    galley.size() + Vec2::new(8.0, 0.0),
                );
                painter.rect_filled(tab, 3.0, ui.visuals().extreme_bg_color.gamma_multiply(0.85));
                painter.galley(tab.min + Vec2::new(4.0, 0.0), galley, slice_color);
            }
        }
        for (i, s) in m.slice_markers.iter().enumerate() {
            let x = to_x(s.at);
            if x < rect.left() || x > rect.right() {
                continue;
            }
            let played = plan
                .as_ref()
                .is_some_and(|p| p.slices.iter().any(|sl| (sl.to - s.at).abs() < 1e-9));
            let color = if played {
                slice_color
            } else {
                slice_color.gamma_multiply(0.4)
            };
            painter.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                Stroke::new(1.5, color),
            );
            let tab = egui::Rect::from_center_size(egui::pos2(x, rect.bottom() - 5.0), Vec2::new(8.0, 10.0));
            painter.rect_filled(tab, 1.0, color);
            let _ = i;
        }
        for x in [from, to] {
            if x < rect.left() - 1.0 || x > rect.right() + 1.0 {
                continue;
            }
            painter.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                Stroke::new(2.0, PLAYHEAD),
            );
            let grip = egui::Rect::from_center_size(
                egui::pos2(x, rect.top() + 6.0),
                Vec2::new(10.0, 10.0),
            );
            painter.rect_filled(grip, 2.0, PLAYHEAD);
        }
        // The envelope: its line over the whole width, a dot at each point.
        let env_color = egui::Color32::from_rgb(110, 200, 255);
        if let Some(env) = Envelope::new(&m.envelope) {
            let pts: Vec<egui::Pos2> = (0..=rect.width() as usize)
                .step_by(2)
                .map(|px| {
                    let x = rect.left() + px as f32;
                    egui::pos2(x, db_to_y(env.db(to_t(x)), rect))
                })
                .collect();
            painter.add(egui::Shape::line(pts, Stroke::new(1.5, env_color)));
            for (x, y) in pt_x.iter().zip(&pt_y) {
                if *x >= rect.left() - 4.0 && *x <= rect.right() + 4.0 {
                    painter.circle_filled(egui::pos2(*x, *y), 4.0, env_color);
                }
            }
        } else if mode == Mode::Envelope {
            let y = db_to_y(0.0, rect);
            painter.line_segment(
                [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                Stroke::new(1.0, env_color.gamma_multiply(0.5)),
            );
        }
        if let Some(t) = playhead {
            let x = to_x(t);
            if x >= rect.left() && x <= rect.right() {
                painter.line_segment(
                    [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                    Stroke::new(1.5, egui::Color32::WHITE),
                );
            }
            // (No repaint asked for here: while a cue plays the window is
            // drawn at its playing rate already, `app.rs`.)
        }
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(match mode {
                Mode::Trim => egui::CursorIcon::ResizeHorizontal,
                _ => egui::CursorIcon::Crosshair,
            });
        }
        // Scrolled along when zoomed in.
        if view.span < dur - 1e-9 {
            let mut from = view.from;
            ui.add(
                egui::Slider::new(&mut from, 0.0..=(dur - view.span))
                    .show_value(false)
                    .text("scroll"),
            );
            view = View { from, ..view }.kept(dur);
        }
        let out = m.end.unwrap_or(dur);
        ui.label(
            RichText::new(format!(
                "In {} · Out {}{} · {}   ({})",
                fmt_time(m.start),
                fmt_time(out),
                if m.end.is_none() { " (end of file)" } else { "" },
                fmt_time((out - m.start).max(0.0)),
                mode.hint(),
            ))
            .weak()
            .small(),
        );
        slice_rows(ui, m, plan.as_ref());
        if !m.envelope.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Envelope: {} point{} (over the file's time, on top of the level and fades)",
                        m.envelope.len(),
                        if m.envelope.len() == 1 { "" } else { "s" }
                    ))
                    .small(),
                );
                if ui.small_button("Clear envelope").clicked() {
                    m.envelope.clear();
                    note_undo(ui.ctx(), |u| u.pressed = true);
                }
            });
        }
    });
    ui.data_mut(|d| {
        d.insert_temp(mode_id, mode);
        d.insert_temp(view_id, (view.from, view.span));
    });
}

/// A row for each slice: where it is and how many times it plays (∞ until
/// devamped). The last slice's plays are the cue's Loop.
fn slice_rows(ui: &mut Ui, m: &mut MediaCue, plan: Option<&crate::media::slices::Plan>) {
    if m.slice_markers.is_empty() {
        return;
    }
    let Some(plan) = plan else { return };
    let n = plan.slices.len();
    egui::Grid::new("slice_rows")
        .num_columns(3)
        .spacing([10.0, 2.0])
        .show(ui, |ui| {
            for (i, s) in plan.slices.iter().enumerate() {
                ui.label(RichText::new(format!("Slice {}", i + 1)).small());
                ui.label(
                    RichText::new(format!("{} – {}", fmt_time(s.from), fmt_time(s.to)))
                        .small()
                        .weak(),
                );
                ui.horizontal(|ui| {
                    let mut forever = s.plays.is_none();
                    let mut count = s.plays.unwrap_or(2);
                    let mut changed = ui
                        .checkbox(&mut forever, "Until devamped")
                        .on_hover_text("It goes round until a devamp moves the cue on")
                        .changed();
                    if !forever {
                        let word = if count == 1 { " play" } else { " plays" };
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut count)
                                    .range(1..=9999)
                                    .suffix(word),
                            )
                            .changed();
                    }
                    if !changed {
                        return;
                    }
                    let plays = if forever { 0 } else { count.max(1) };
                    if i + 1 == n {
                        // The last slice is the cue's Loop.
                        m.loop_media = plays != 1;
                        m.loop_count = if plays == 1 { 0 } else { plays };
                    } else if let Some(mk) = m
                        .slice_markers
                        .iter_mut()
                        .find(|mk| (mk.at - s.to).abs() < 1e-9)
                    {
                        mk.plays = plays;
                    }
                });
                ui.end_row();
            }
        });
    ui.horizontal(|ui| {
        if ui.small_button("Clear slices").clicked() {
            m.slice_markers.clear();
            note_undo(ui.ctx(), |u| u.pressed = true);
        }
        ui.label(
            RichText::new("Devamp moves a slice that goes round on to the next.")
                .small()
                .weak(),
        );
    });
}

#[cfg(test)]
#[path = "wave_edit_tests.rs"]
mod tests;
