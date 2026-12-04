//! Camera alignment on the Displays page (`settings::ALIGN_CAMERA`): the
//! section's button, and the window it opens: choose the camera and the
//! displays, look through the camera, start (the displays show stripes, the
//! camera watches), then the result on the camera's still (each projector's
//! outline, the overlaps, the canvas, its corners draggable), and Apply,
//! which writes the meshes and blend maps into the show as one undo step.
//! With *Match brightness and colour* the projectors also show flat fields,
//! and the result has *Match* (how even), the colour choice, the figures
//! (the darkest white as a share of the brightest, before and after; the
//! whites' ΔE) and the camera's still as the wall will be (`align::light`).
//! The run itself is the app's (`app/align.rs`); `align::session` is what
//! the two share.

use super::{Action, UiState, settings, stage_edit};
use crate::align::Frame;
use crate::align::light::{CELL, Colour, LightSolved};
use crate::align::session::{Outcome, Request, SIMULATED_CAMERA, Status, simulate};
use crate::align::solve::{COVER_CELL, CanvasChoice, Quad};
use crate::engine::Engine;
use crate::show::{OutputId, Show};
use egui::{Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::sync::Arc;

/// The window's title (and the section's button, with "…").
pub(super) const TITLE: &str = "Align projectors with a camera";

/// The preview governor's name for the camera picture.
const PREVIEW: crate::preview_pace::PreviewId =
    crate::preview_pace::PreviewId::Other("align camera", 0);

/// Each projector's outline colour, in turn.
const COLOURS: [Color32; 6] = [
    Color32::from_rgb(80, 200, 255),
    Color32::from_rgb(255, 120, 200),
    Color32::from_rgb(140, 255, 120),
    Color32::from_rgb(255, 200, 80),
    Color32::from_rgb(190, 150, 255),
    Color32::from_rgb(255, 255, 255),
];
const CANVAS: Color32 = Color32::from_rgb(255, 230, 0);

/// The Displays page's section.
pub(super) fn section(ui: &mut Ui, actions: &mut Vec<Action>) {
    settings::section(ui, &settings::ALIGN_CAMERA.heading(), |ui| {
        ui.label(
            RichText::new(
                "A camera that sees the whole projection surface lines up projectors that \
                 overlap: each \
                 shows stripes in turn while the camera watches, and NewQ works out each one's \
                 warp and the blend between them, and can match their brightness and colour \
                 too. Nothing in the show changes until you apply the result. (So far tried \
                 only in simulation, not with a real camera.)",
            )
            .weak()
            .small(),
        );
        let r = ui.button(format!("{TITLE}…"));
        stage_edit::note(ui, &format!("Displays ▸ {TITLE}…"), &r);
        if r.clicked() {
            actions.push(Action::OpenAlign);
        }
    });
}

/// Why a capture can't start (or go on) now, in words: in Show mode, on a
/// computer that follows a primary, or while Test Mode runs.
pub fn refused(st: &UiState) -> Option<&'static str> {
    if st.show_mode {
        Some("Not in Show mode: the stripes would cover the show. Leave Show mode first.")
    } else if super::network::locked(st) {
        Some(
            "This computer follows a primary, so its show is run from there: align its \
             displays on this computer when it isn't following.",
        )
    } else if st.test_locked {
        Some("Not while Test Mode runs.")
    } else {
        None
    }
}

/// The window was closed: a capture or a solve under way is cancelled
/// (the app puts the displays back), and a result not applied is let go.
pub(super) fn closed(st: &mut UiState) {
    st.align.open = false;
    st.align.looking = false;
    st.align.confirming = false;
    match st.align.status {
        Status::Capturing(_) | Status::Solving => st.align.request = Some(Request::Cancel),
        Status::Solved(_) => {
            log::info!("align: the window was closed with a result not applied; it is let go");
            if st.align.place.placing {
                st.align.request = Some(Request::Cancel);
            }
            st.align.status = Status::Idle;
            st.align.corners = None;
        }
        Status::Idle | Status::Failed(_) => {}
    }
}

/// The displays of this computer that can be aligned: whole displays, on
/// this computer, with a monitor (with the simulated camera, any).
fn candidates(show: &Show, st: &UiState) -> Vec<(OutputId, String, bool)> {
    show.outputs
        .iter()
        .filter(|o| !o.is_sub_display() && o.is_on(st.net.me.id) && o.enabled)
        // (A mapped projector's display is captured for its place on the
        // 3D stage, `align_place`; the 2D warp isn't written to it.)
        .filter(|o| !show.is_shared(o.id))
        // (An MPCDI file's warp and blend would hide what Apply writes.)
        .filter(|o| show.mpcdi_of(o.id).is_none())
        .map(|o| {
            let here = matches!(
                st.display_states.get(&o.id),
                Some(crate::show::DisplayState::Connected(_))
            );
            let name = match show
                .stage3d
                .projectors
                .iter()
                .find(|p| p.display == Some(o.id))
            {
                Some(p) => format!("{} ({} on the 3D stage)", o.name, p.name),
                None => o.name.clone(),
            };
            (o.id, name, here)
        })
        .collect()
}

/// The window, while open.
pub(super) fn window(
    ctx: &egui::Context,
    show: &Show,
    engine: &mut Engine,
    st: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if !st.align.open {
        return;
    }
    let mut open = true;
    egui::Window::new(TITLE)
        .open(&mut open)
        .default_width(760.0)
        .resizable(true)
        .show(ctx, |ui| body(ui, show, engine, st, actions));
    if !open {
        closed(st);
    }
}

fn body(
    ui: &mut Ui,
    show: &Show,
    engine: &mut Engine,
    st: &mut UiState,
    actions: &mut Vec<Action>,
) {
    if let Some(words) = &st.align.applied {
        ui.label(RichText::new(words).color(Color32::from_rgb(120, 220, 120)));
        ui.separator();
    }
    match st.align.status.clone() {
        Status::Idle | Status::Failed(_) => setup(ui, show, engine, st),
        Status::Capturing(p) => {
            ui.label(RichText::new("Capturing").strong());
            ui.add(
                egui::ProgressBar::new(p.done as f32 / p.of.max(1) as f32)
                    .text(format!("{} of {}", p.done, p.of)),
            );
            ui.label(&p.words);
            ui.label(
                RichText::new(
                    "The displays being aligned show the patterns instead of the show; they go \
                     back as they were when it ends or is cancelled.",
                )
                .weak()
                .small(),
            );
            live_picture(ui, st);
            let r = ui.button("Cancel");
            stage_edit::note(ui, &format!("{TITLE} ▸ Cancel"), &r);
            if r.clicked() {
                st.align.request = Some(Request::Cancel);
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        Status::Solving => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Working out each projector's warp and blend…");
            });
            let r = ui.button("Cancel");
            stage_edit::note(ui, &format!("{TITLE} ▸ Cancel"), &r);
            if r.clicked() {
                st.align.request = Some(Request::Cancel);
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        // (Scrolled: with the brightness and colour part it can be taller
        // than the window.)
        Status::Solved(o) => {
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .show(ui, |ui| result(ui, show, &o, st, actions));
        }
    }
}

/// Choosing, before a capture.
fn setup(ui: &mut Ui, show: &Show, engine: &mut Engine, st: &mut UiState) {
    if let Status::Failed(e) = &st.align.status {
        settings::warning(ui, e);
    }
    let size_before = st.align.settings.size;
    let a = &mut st.align;
    egui::Grid::new("align_setup")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Camera");
            ui.horizontal(|ui| {
                let mut names: Vec<String> = engine.cameras().to_vec();
                if simulate() {
                    names.insert(0, SIMULATED_CAMERA.to_string());
                }
                let shown = if a.settings.camera.is_empty() {
                    "Choose a camera".to_string()
                } else {
                    a.settings.camera.clone()
                };
                let r = egui::ComboBox::from_id_salt("align_camera")
                    .selected_text(shown)
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        if names.is_empty() {
                            ui.label("Looking for cameras…");
                        }
                        for n in names {
                            let r = ui.selectable_label(a.settings.camera == n, &n);
                            stage_edit::note(ui, &format!("{TITLE} ▸ Camera ▸ {n}"), &r);
                            if r.clicked() {
                                a.settings.camera = n;
                                if a.looking {
                                    a.request = Some(Request::Look(true));
                                }
                            }
                        }
                    });
                stage_edit::note(ui, &format!("{TITLE} ▸ Camera"), &r.response);
                if ui
                    .small_button("⟳")
                    .on_hover_text("Look for cameras again")
                    .clicked()
                {
                    engine.refresh_cameras();
                }
            });
            ui.end_row();
            ui.label("Its picture");
            egui::ComboBox::from_id_salt("align_camera_size")
                .selected_text(format!("{} × {}", a.settings.size.0, a.settings.size.1))
                .show_ui(ui, |ui| {
                    for size in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
                        ui.selectable_value(
                            &mut a.settings.size,
                            size,
                            format!("{} × {}", size.0, size.1),
                        );
                    }
                });
            ui.end_row();
            if a.settings.size != size_before && a.looking {
                // The camera is opened again at the new size.
                a.request = Some(Request::Look(true));
            }
            ui.label("Wait after a change");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut a.settings.latency_ms)
                        .range(0..=5000)
                        .suffix(" ms"),
                );
                ui.label(
                    RichText::new(
                        "after the camera sees a pattern change, before its picture is taken \
                         (the camera's and projectors' own delay)",
                    )
                    .weak()
                    .small(),
                );
            });
            ui.end_row();
            ui.label("Give up after");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut a.settings.wait_s)
                        .range(0.5..=30.0)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" s"),
                );
                ui.label(
                    RichText::new("if the camera sees no change when a projector goes white")
                        .weak()
                        .small(),
                );
            });
            ui.end_row();
            ui.label("Brightness and colour");
            let r = ui
                .checkbox(&mut a.settings.light, "Match them too")
                .on_hover_text(
                    "After its stripes each projector shows red, green, blue, a grey and white \
                     again, and the camera (in colour) reads how bright each part of the \
                     projection surface is and each projector's colour. Lock the camera's exposure, gain and white \
                     balance first: an automatic one is refused.",
                );
            stage_edit::note(ui, &format!("{TITLE} ▸ Match brightness and colour"), &r);
            if r.changed() && a.looking {
                // The camera is opened again, in colour or not.
                a.request = Some(Request::Look(true));
            }
            ui.end_row();
        });
    ui.add_space(6.0);
    ui.label(RichText::new("Displays to align").strong());
    let choices = candidates(show, st);
    let sim = simulate() && st.align.settings.camera == SIMULATED_CAMERA;
    let a = &mut st.align;
    if choices.is_empty() {
        ui.label(RichText::new("This computer has no displays to align.").weak());
    }
    for (id, name, here) in &choices {
        let usable = *here || sim;
        let mut on = a.settings.displays.contains(id);
        let r = ui.add_enabled(usable, egui::Checkbox::new(&mut on, name));
        stage_edit::note(ui, &format!("{TITLE} ▸ {name}"), &r);
        let r = if usable {
            r
        } else {
            r.on_disabled_hover_text(
                "Not shown on a monitor of this computer: choose its monitor first.",
            )
        };
        if r.changed() {
            if on {
                a.settings.displays.push(*id);
            } else {
                a.settings.displays.retain(|d| d != id);
            }
        }
    }
    a.settings
        .displays
        .retain(|d| choices.iter().any(|(c, _, here)| c == d && (*here || sim)));
    ui.label(
        RichText::new(
            "Only this computer's displays can be aligned here. Each shows its patterns over its whole \
             monitor in turn, the others black; the camera must see all of them at once.",
        )
        .weak()
        .small(),
    );
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let mut look = a.looking;
        let r = ui.add_enabled(
            !a.settings.camera.is_empty(),
            egui::Checkbox::new(&mut look, "Look through the camera"),
        );
        stage_edit::note(ui, &format!("{TITLE} ▸ Look through the camera"), &r);
        if r.changed() {
            a.request = Some(Request::Look(look));
            a.looking = look;
        }
    });
    if let Some(e) = &st.align.camera_error {
        settings::warning(ui, e);
    }
    if st.align.looking {
        live_picture(ui, st);
    }
    let epoch = st.show_epoch;
    let refusal = refused(st);
    if let Some(w) = refusal {
        settings::warning(ui, w);
    }
    let playing = engine.is_active();
    let a = &mut st.align;
    let ready = !a.settings.camera.is_empty() && !a.settings.displays.is_empty();
    let start = |a: &mut crate::align::session::AlignUi| {
        a.applied = None;
        a.confirming = false;
        a.epoch = epoch;
        a.request = Some(Request::Start);
        a.status = Status::Capturing(crate::align::capture::Progress {
            done: 0,
            of: 1,
            words: "Starting…".into(),
            finished: false,
            cancelled: false,
        });
    };
    if a.confirming && refusal.is_none() {
        settings::warning(
            ui,
            "Cues are playing: while it captures, the displays being aligned show stripes \
             instead, which the audience would see.",
        );
        ui.horizontal(|ui| {
            let r = ui.button("Start anyway");
            stage_edit::note(ui, &format!("{TITLE} ▸ Start anyway"), &r);
            if r.clicked() {
                start(a);
            }
            let r = ui.button("Not now");
            stage_edit::note(ui, &format!("{TITLE} ▸ Not now"), &r);
            if r.clicked() {
                a.confirming = false;
            }
        });
        return;
    }
    let r = ui
        .add_enabled(
            ready && refusal.is_none(),
            egui::Button::new(RichText::new("Start").strong()),
        )
        .on_disabled_hover_text(refusal.unwrap_or("Choose a camera and at least one display."));
    stage_edit::note(ui, &format!("{TITLE} ▸ Start"), &r);
    if r.clicked() {
        if playing {
            a.confirming = true;
        } else {
            start(a);
        }
    }
}

/// A grey frame as a texture of at most `most` pixels across, each pixel
/// kept first changed by `level` (x, y, its level), then tinted by `tint`.
pub(super) fn texture_of(
    ctx: &egui::Context,
    name: &str,
    frame: &Frame,
    most: u32,
    level: Option<&dyn Fn(u32, u32, u8) -> u8>,
    tint: Option<&dyn Fn(u32, u32) -> Option<Color32>>,
) -> egui::TextureHandle {
    let step = frame.width.div_ceil(most.max(16)).max(1);
    let (w, h) = (frame.width / step, frame.height / step);
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let (cx, cy) = (x * step, y * step);
            let v = frame.at(cx.min(frame.width - 1), cy.min(frame.height - 1));
            let v = level.map_or(v, |l| l(cx, cy, v));
            let grey = Color32::from_gray(v);
            pixels.push(match tint.and_then(|t| t(cx, cy)) {
                Some(c) => Color32::from_rgb(
                    ((grey.r() as u32 + c.r() as u32) / 2) as u8,
                    ((grey.g() as u32 + c.g() as u32) / 2) as u8,
                    ((grey.b() as u32 + c.b() as u32) / 2) as u8,
                ),
                None => grey,
            });
        }
    }
    let image = egui::ColorImage::new([w as usize, h as usize], pixels);
    ctx.load_texture(name, image, egui::TextureOptions::LINEAR)
}

/// The camera's live picture, drawn as the preview governor allows.
fn live_picture(ui: &mut Ui, st: &UiState) {
    let Some((n, frame)) = st.align.live.clone() else {
        ui.label(RichText::new("Waiting for the camera…").weak());
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let budget = st.preview_budget(PREVIEW);
    let key = egui::Id::new("align_live_texture");
    let kept: Option<(u64, egui::TextureHandle)> = ui.data(|d| d.get_temp(key));
    let tex = match kept {
        Some((k, t)) if k == n || !budget.draw => t,
        _ => {
            let most = (640.0 * budget.scale.clamp(0.1, 1.0)) as u32;
            let t = texture_of(ui.ctx(), "align live", &frame, most, None, None);
            ui.data_mut(|d| d.insert_temp(key, (n, t.clone())));
            t
        }
    };
    let width = ui.available_width().min(640.0);
    let size = Vec2::new(
        width,
        width * frame.height as f32 / frame.width.max(1) as f32,
    );
    ui.add(egui::Image::new(&tex).fit_to_exact_size(size));
    if !budget.paused {
        ui.ctx()
            .request_repaint_after(budget.every.max(std::time::Duration::from_millis(33)));
    }
}

/// The result: the still with the outlines, overlaps and canvas; Apply.
fn result(ui: &mut Ui, show: &Show, o: &Arc<Outcome>, st: &mut UiState, actions: &mut Vec<Action>) {
    let solved = &o.solved;
    if solved.projectors.is_empty() {
        // Nothing in 2D (only mapped projectors, or the 2D solve couldn't):
        // its words, then the 3D stage's part.
        for w in &solved.words {
            ui.label(w);
        }
        super::align_place::section(ui, show, st, o, actions);
        ui.add_space(6.0);
        let r = ui.button("Cancel").on_hover_text("Leave the show as it is");
        stage_edit::note(ui, &format!("{TITLE} ▸ Cancel"), &r);
        if r.clicked() {
            if st.align.place.placing {
                st.align.request = Some(Request::Cancel);
            }
            st.align.status = Status::Idle;
            st.align.corners = None;
        }
        return;
    }
    let (cw, ch) = (o.still.width as f32, o.still.height as f32);
    let key = egui::Id::new("align_still_texture");
    let lit = match &solved.light {
        Some(Ok(l)) => Some(l),
        _ => None,
    };
    let after = st.align.show_after && lit.is_some();
    let choice = st.align.light;
    // (The choice only matters to the picture as it would be after: moving
    // the slider doesn't make the plain still again.)
    let stamp = if after {
        (
            Arc::as_ptr(o) as usize,
            true,
            choice.match_pct.to_bits(),
            choice.colour as u8,
        )
    } else {
        (Arc::as_ptr(o) as usize, false, 0, 0)
    };
    let kept: Option<((usize, bool, u32, u8), egui::TextureHandle)> = ui.data(|d| d.get_temp(key));
    let tex = match kept {
        Some((k, t)) if k == stamp => t,
        _ => {
            // As it would be after: one multiplier a cell, one multiply a
            // pixel kept (`after_level`).
            let gains = lit.filter(|_| after).map(|l| after_gains(l, &choice));
            let (lc, lr) = lit.map_or((1, 1), |l| (l.cols, l.rows));
            let level = move |x: u32, y: u32, v: u8| match &gains {
                Some(g) => {
                    let k = (y as usize / CELL).min(lr - 1) * lc + (x as usize / CELL).min(lc - 1);
                    after_level(v, g[k])
                }
                None => v,
            };
            let (cols, rows) = solved.cover_size;
            let cover = solved.cover.clone();
            let tint = move |x: u32, y: u32| {
                let (cx, cy) = (x as usize / COVER_CELL, y as usize / COVER_CELL);
                if cx >= cols || cy >= rows {
                    return None;
                }
                // (Not over the wall as it will be: its overlap is what to see.)
                (!after && cover[cy * cols + cx] >= 2).then_some(Color32::from_rgb(255, 140, 0))
            };
            let t = texture_of(
                ui.ctx(),
                "align still",
                &o.still,
                960,
                Some(&level),
                Some(&tint),
            );
            ui.data_mut(|d| d.insert_temp(key, (stamp, t.clone())));
            t
        }
    };
    ui.label(RichText::new("The result").strong());
    ui.label(
        RichText::new(
            "What the camera saw with every projector white: each projector's outline, their \
             overlaps in orange, and the canvas (the picture's place) in yellow. Drag the \
             canvas's corners to put it somewhere else.",
        )
        .weak()
        .small(),
    );
    let width = ui.available_width().min(900.0);
    let size = Vec2::new(width, width * ch / cw.max(1.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.image(
        tex.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    let to_screen = |c: [f64; 2]| {
        Pos2::new(
            rect.min.x + c[0] as f32 / cw * rect.width(),
            rect.min.y + c[1] as f32 / ch * rect.height(),
        )
    };
    let from_screen = |p: Pos2| {
        [
            ((p.x - rect.min.x) / rect.width() * cw) as f64,
            ((p.y - rect.min.y) / rect.height() * ch) as f64,
        ]
    };
    for (i, p) in solved.projectors.iter().enumerate() {
        let colour = COLOURS[i % COLOURS.len()];
        let points: Vec<Pos2> = p.outline.iter().map(|c| to_screen(*c)).collect();
        painter.add(egui::Shape::closed_line(
            points.clone(),
            Stroke::new(2.0, colour),
        ));
        if !points.is_empty() {
            let mid = points.iter().fold(Vec2::ZERO, |a, p| a + p.to_vec2()) / points.len() as f32;
            painter.text(
                mid.to_pos2(),
                egui::Align2::CENTER_CENTER,
                &p.name,
                egui::FontId::proportional(14.0),
                colour,
            );
        }
    }
    // The canvas, its corners draggable.
    let mut quad: Quad = st.align.corners.unwrap_or(solved.canvas);
    let corners: Vec<Pos2> = quad.iter().map(|c| to_screen(*c)).collect();
    painter.add(egui::Shape::closed_line(
        corners.clone(),
        Stroke::new(2.0, CANVAS),
    ));
    let mut moved = false;
    for (k, at) in corners.iter().enumerate() {
        let handle = Rect::from_center_size(*at, Vec2::splat(14.0));
        let r = ui.interact(handle, ui.id().with(("align_corner", k)), Sense::drag());
        stage_edit::note(ui, &format!("{TITLE} ▸ Corner {}", k + 1), &r);
        if r.dragged() {
            let p = *at + r.drag_delta();
            let p = Pos2::new(
                super::within(p.x, rect.min.x, rect.max.x),
                super::within(p.y, rect.min.y, rect.max.y),
            );
            quad[k] = from_screen(p);
            moved = true;
        }
        painter.circle_filled(*at, if r.hovered() { 7.0 } else { 5.0 }, CANVAS);
    }
    if moved {
        st.align.corners = Some(quad);
    }
    for w in &solved.words {
        ui.label(w);
    }
    for (_, w) in &solved.unseen {
        settings::warning(ui, w);
    }
    light_section(ui, solved.light.as_ref(), st);
    let other_show = st.align.epoch != st.show_epoch;
    if other_show {
        settings::warning(
            ui,
            "Another show has been opened since this was captured: it can't be applied to it.",
        );
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let r = ui
            .add_enabled(
                !other_show,
                egui::Button::new(RichText::new("Apply").strong()),
            )
            .on_hover_text(
                "Write each display's warp and blend into the show (one step to undo). They stay \
             ordinary warps you can still move by hand.",
            );
        stage_edit::note(ui, &format!("{TITLE} ▸ Apply"), &r);
        if r.clicked() {
            actions.push(Action::ApplyAlignment);
        }
        let r = ui.button("Cancel").on_hover_text("Leave the show as it is");
        stage_edit::note(ui, &format!("{TITLE} ▸ Cancel"), &r);
        if r.clicked() {
            if st.align.place.placing {
                st.align.request = Some(Request::Cancel);
            }
            st.align.status = Status::Idle;
            st.align.corners = None;
        }
        if st.align.corners.is_some() {
            let r = ui.button("Use these corners");
            stage_edit::note(ui, &format!("{TITLE} ▸ Use these corners"), &r);
            if r.clicked() {
                st.align.request = Some(Request::Resolve(CanvasChoice::Corners(quad)));
            }
        }
        let r = ui.button("Largest rectangle").on_hover_text(
            "Put the canvas back on the largest upright rectangle the projectors light",
        );
        stage_edit::note(ui, &format!("{TITLE} ▸ Largest rectangle"), &r);
        if r.clicked() {
            st.align.request = Some(Request::Resolve(CanvasChoice::Largest));
        }
    });
    super::align_place::section(ui, show, st, o, actions);
}

/// For the camera's still as the projection surface would be with
/// `choice`: per cell, what a code is multiplied by. A cell's light scaled
/// by `f` through the camera's response `(v/255)^g` is the code times
/// `f^(1/g)`, so one power a cell, none a pixel.
fn after_gains(l: &LightSolved, choice: &crate::align::light::Choice) -> Vec<f32> {
    let g = l.response.gamma;
    (0..l.cols * l.rows)
        .map(|k| (l.factor(k, choice) as f64).max(0.0).powf(1.0 / g) as f32)
        .collect()
}

/// A code `v` as it would be after, by its cell's multiplier (white stays
/// at the top).
fn after_level(v: u8, gain: f32) -> u8 {
    (v as f32 * gain).round().clamp(0.0, 255.0) as u8
}

/// The result's brightness and colour part: why it can't be used, or
/// *Match*, the colour choice, the figures and *Show the wall after*.
fn light_section(ui: &mut Ui, light: Option<&Result<LightSolved, String>>, st: &mut UiState) {
    let Some(light) = light else {
        return;
    };
    ui.add_space(4.0);
    ui.label(RichText::new("Brightness and colour").strong());
    let l = match light {
        Err(e) => {
            settings::warning(ui, e);
            ui.label(
                RichText::new(
                    "Apply still writes the warps and blends, with no brightness or colour match.",
                )
                .weak()
                .small(),
            );
            return;
        }
        Ok(l) => l,
    };
    if let Some(w) = &l.warning {
        settings::warning(ui, w);
    }
    for w in &l.words {
        ui.label(RichText::new(w).weak().small());
    }
    let a = &mut st.align;
    egui::Grid::new("align_light")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Match");
            let mut pct = super::within(a.light.match_pct, 0.0, 100.0);
            let r = ui
                .add(
                    egui::Slider::new(&mut pct, 0.0..=100.0)
                        .suffix(" %")
                        .fixed_decimals(0),
                )
                .on_hover_text(
                    "How even the projection surface's brightness is made: 100% fully even (every part as \
                     bright as the dimmest part can be), 0% left as it is. Evenness costs \
                     brightness: nothing is ever made brighter.",
                );
            stage_edit::note(ui, &format!("{TITLE} ▸ Match"), &r);
            if r.changed() {
                a.light.match_pct = pct;
            }
            ui.end_row();
            ui.label("Colour");
            let r = egui::ComboBox::from_id_salt("align_light_colour")
                .selected_text(if l.colour {
                    a.light.colour.label()
                } else {
                    Colour::Off.label()
                })
                .show_ui(ui, |ui| {
                    for c in Colour::ALL {
                        let usable = match c {
                            Colour::Off => true,
                            Colour::Channels => l.colour,
                            Colour::Matrix => l.has_matrix(),
                        };
                        let r = ui.add_enabled(
                            usable,
                            egui::Button::selectable(a.light.colour == c, c.label()),
                        );
                        stage_edit::note(ui, &format!("{TITLE} ▸ Colour ▸ {}", c.label()), &r);
                        if r.clicked() {
                            a.light.colour = c;
                        }
                    }
                });
            stage_edit::note(ui, &format!("{TITLE} ▸ Colour"), &r.response);
            ui.end_row();
        });
    let choice = if l.colour {
        a.light
    } else {
        crate::align::light::Choice {
            colour: Colour::Off,
            ..a.light
        }
    };
    let e = l.evenness(&choice);
    ui.label(format!(
        "Across the projection surface the darkest white is {:.0}% of the brightest now; \
         worked out from these readings, it would be {:.0}% after, and the brightest white \
         {:.0}% of what it is now.",
        e.before * 100.0,
        e.after * 100.0,
        e.kept * 100.0
    ));
    if l.colour {
        let (now, after) = (l.delta_e.0, l.delta_e.1[choice.colour as usize]);
        ui.label(format!(
            "The projectors' whites differ by up to ΔE {now:.1} now, {after:.1} after (as the \
             camera sees colour)."
        ));
    }
    let r = ui.checkbox(&mut a.show_after, "Show it as it would be after");
    stage_edit::note(ui, &format!("{TITLE} ▸ Show it as it would be after"), &r);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::light::linear;

    /// The after view's one multiply a pixel is the light scaled through the
    /// camera's response, `255 (lin(v) f)^(1/g)` capped at white, within a
    /// code, for every code, gamma and factor.
    #[test]
    fn the_after_views_multiply_is_the_light_scaled_within_a_code() {
        for g in [1.8f64, 2.2, 2.6] {
            for f in [0.0f64, 0.31, 0.5, 0.77, 1.0, 1.4] {
                let gain = f.powf(1.0 / g) as f32;
                for v in 0..=255u8 {
                    let want = (255.0 * (linear(v as f32, g) * f).min(1.0).powf(1.0 / g)).round();
                    let got = after_level(v, gain) as f64;
                    assert!(
                        (got - want).abs() <= 1.0,
                        "g {g} f {f} v {v}: {got} not {want}"
                    );
                }
            }
        }
    }
}
