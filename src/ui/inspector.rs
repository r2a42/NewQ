//! The cue inspector in tabs (Basics, a text's Style, Triggers, Time & loops, Levels,
//! Geometry, Effects), as QLab splits it: a header with the cue and its
//! buttons, a row of the tabs the cue's kind has (`props::parts_of`), and the
//! chosen tab's controls, which scroll with a bar in sight and room under the
//! last row. The tab is remembered per kind for the session; Ctrl+1…6 (Cmd on
//! a Mac) picks one while the inspector has the focus (its last click).
//!
//! Also here: the cue templates (Settings ▸ Show ▸ Cue templates, drawn with
//! the same tabs) and Copy / Paste properties with its dialog. The show's side
//! of both is `show::props`.

use super::*;
use crate::show::props::{self, PropGroup, TEMPLATE_KINDS, parts_of};

/// From this width up, Basics shows the cue beside what its kind does.
pub(super) const SIDE_BY_SIDE: f32 = 720.0;

/// Room under a tab's last row, so it is never cut by the edge.
const END_ROOM: f32 = 40.0;

/// The digit keys that pick the tabs, in order.
const TAB_KEYS: [Key; 6] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
];

/// The inspector's state for the session (nothing of it is saved).
#[derive(Default)]
pub struct State {
    /// The tab last chosen for each kind of cue (by its label).
    tabs: HashMap<&'static str, Part>,
    /// The last click was in the inspector: Ctrl+1…6 picks its tabs.
    focused: bool,
    /// Copy properties: a copy of the cue, the show it was copied in
    /// (`UiState::show_epoch`), and whether its pre-wait is its place on a
    /// timeline or in a slide show (`props::timed`) and it is a group's child.
    copied: Option<(Cue, u64, (bool, bool))>,
    /// The Paste properties dialog is open.
    pasting: bool,
    /// The window it opens in: the one it was asked for in (None: the main).
    pasting_in: Option<crate::dock::Pane>,
    /// The copy is from a show taken from the show network since (its ids
    /// may name that show's displays): pasted as from another show.
    foreign: bool,
    /// The groups ticked when properties were last pasted (None: never, so
    /// every one that applies is ticked).
    ticked: Option<Vec<PropGroup>>,
    /// The kind whose template the templates page shows.
    template_kind: Option<CueType>,
}

impl State {
    /// The tab to show for a cue of kind `ty`: the one last chosen for that
    /// kind, if it has it, else Basics.
    pub fn tab(&self, ty: CueType) -> Part {
        let t = self.tabs.get(ty.label()).copied().unwrap_or(Part::Basics);
        if parts_of(ty).contains(&t) {
            t
        } else {
            Part::Basics
        }
    }

    pub fn set_tab(&mut self, ty: CueType, tab: Part) {
        self.tabs.insert(ty.label(), tab);
    }

    pub fn has_copied(&self) -> bool {
        self.copied.is_some()
    }

    pub fn is_pasting(&self) -> bool {
        self.pasting
    }

    /// Close the paste dialog (show mode, a test, another show).
    pub fn close_dialog(&mut self) {
        self.pasting = false;
    }

    /// The user's show is back after a test (its epoch `was`, now `now`):
    /// a copy made in it is from this show again.
    pub fn restamp(&mut self, was: u64, now: u64) {
        if let Some(c) = &mut self.copied
            && c.1 == was
        {
            c.1 = now;
        }
    }

    /// The show was replaced by one from the show network: the copy is
    /// pasted as from another show.
    pub fn copied_from_elsewhere(&mut self) {
        if self.copied.is_some() {
            self.foreign = true;
        }
    }
}

/// What the inspector's menus and keys ask for (`Action::Inspector`).
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// Copy a cue's properties (None: the selected cue's).
    CopyProperties(Option<CueId>),
    /// Open the Paste properties dialog for the selected cues.
    AskPasteProperties,
    /// Paste these groups of the copied properties onto the selected cues.
    PasteProperties(Vec<PropGroup>),
    /// Close the dialog.
    CancelPaste,
    /// Make this cue the template for its kind.
    MakeTemplate(CueId),
    /// Start a template for this kind from NewQ's own settings.
    NewTemplate(CueType),
    /// Back to NewQ's own settings for this kind.
    ResetTemplate(CueType),
}

impl Do {
    pub fn edits_the_show(&self) -> bool {
        !matches!(self, Do::CopyProperties(_) | Do::CancelPaste)
    }
}

/// What `Do` does.
pub(super) fn apply(d: Do, show: &mut Show, engine: &mut Engine, st: &mut UiState) {
    match d {
        Do::CopyProperties(id) => {
            if let Some(c) = id.or(st.selected).and_then(|id| show.cue(id)) {
                let timed = (props::timed(show, c), c.parent.is_some());
                st.inspector.copied = Some((c.clone(), st.show_epoch, timed));
                st.inspector.foreign = false;
                engine.log(format!("Copied the properties of {}", cue_label(c)));
            }
        }
        Do::AskPasteProperties => {
            if st.inspector.copied.is_none() {
                engine.log("Copy a cue's properties first (Ctrl+Alt+C)");
            } else if !st.selection(show).is_empty() {
                st.inspector.pasting = true;
                st.inspector.pasting_in = st.drawing_in;
            }
        }
        Do::CancelPaste => st.inspector.pasting = false,
        Do::PasteProperties(groups) => {
            st.inspector.pasting = false;
            let Some((from, epoch, timed)) = st.inspector.copied.clone() else {
                return;
            };
            let picked = st.selection(show);
            let src = props::Source {
                same_show: epoch == st.show_epoch && !st.inspector.foreign,
                timed: timed.0,
                child: timed.1,
            };
            let n = show.paste_properties_from(&from, &picked, &groups, src);
            st.inspector.ticked = Some(groups);
            engine.log(match n {
                0 => "Nothing pasted: those properties don't apply to the cues selected".into(),
                1 => "Pasted the properties onto 1 cue".to_string(),
                n => format!("Pasted the properties onto {n} cues"),
            });
        }
        Do::MakeTemplate(id) => {
            if let Some(c) = show.cue(id).cloned() {
                let ty = c.kind.cue_type();
                show.set_template(&c);
                engine.log(format!(
                    "New {} cues start as {} ({})",
                    ty.label().to_lowercase(),
                    cue_label(&c),
                    settings::TEMPLATES.path()
                ));
            }
        }
        Do::NewTemplate(ty) => show.new_template(ty),
        Do::ResetTemplate(ty) => {
            show.reset_template(ty);
            engine.log(format!(
                "New {} cues start with NewQ's own settings",
                ty.label().to_lowercase()
            ));
        }
    }
}

/// A heading over a group of controls within a tab.
pub(super) fn section<R>(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(theme::space::L);
    ui.label(
        RichText::new(title)
            .size(theme::size::BODY)
            .strong()
            .color(theme::TEXT_STRONG),
    );
    ui.add_space(theme::space::XS);
    body(ui)
}

/// The whole inspector: what is selected, the header, the tabs and the
/// chosen tab's controls (in their own scroll area: the hosts don't scroll it).
pub(super) fn panel(
    ui: &mut Ui,
    show: &mut Show,
    engine: &mut Engine,
    st: &mut UiState,
    actions: &mut Vec<Action>,
    picked: usize,
) {
    // The focus, for the keys: where the last click was.
    let area = ui.max_rect();
    let press = ui.input(|i| {
        i.pointer
            .any_pressed()
            .then(|| i.pointer.interact_pos())
            .flatten()
    });
    if let Some(p) = press {
        st.inspector.focused = area.contains(p);
    }
    if picked > 1 {
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "{picked} cues selected: a change here is made in all of them (their \
                     names, files and text stay as they are)."
                ))
                .color(theme::WARNING),
            )
            .wrap(),
        );
    }
    let Some(cue) = st.selected.and_then(|id| show.cue(id)) else {
        ui.label(RichText::new("Select a cue to edit it.").weak());
        // The pane keeps its size (a panel shrinks to what it holds).
        ui.allocate_space(ui.available_size());
        return;
    };
    let ty = cue.kind.cue_type();
    header(ui, cue, actions);
    let mut tab = st.inspector.tab(ty);
    if st.inspector.focused {
        let parts = parts_of(ty);
        ui.input_mut(|i| {
            for (n, key) in TAB_KEYS.iter().enumerate() {
                if i.consume_key(egui::Modifiers::COMMAND, *key)
                    && let Some(p) = parts.get(n)
                {
                    tab = *p;
                }
            }
        });
    }
    tab_bar(ui, parts_of(ty), &mut tab);
    st.inspector.set_tab(ty, tab);
    egui::ScrollArea::vertical()
        .id_salt(("inspector_tab", ty.label(), tab))
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            ui.add_space(theme::space::S);
            inspector_one(ui, show, engine, st, actions, tab);
            ui.add_space(END_ROOM);
            #[cfg(test)]
            ui.data_mut(|d| {
                d.insert_temp(
                    egui::Id::new("inspector_end"),
                    (ui.min_rect().bottom(), ui.clip_rect()),
                )
            });
        });
}

/// The cue's icon, number · name and kind, and its buttons.
fn header(ui: &mut Ui, cue: &Cue, actions: &mut Vec<Action>) {
    let ty = cue.kind.cue_type();
    let id = cue.id;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("⏹ Stop").clicked() {
                actions.push(Action::StopSelected);
            }
            if ui
                .button("Fade out")
                .on_hover_text("Fade this cue out with its own fade-out time")
                .clicked()
            {
                actions.push(Action::FadeOutSelected);
            }
            if ui
                .button("🎧 Audition")
                .on_hover_text(
                    "Hear and see this cue here alone, never in the house (Ctrl+Shift+A)",
                )
                .clicked()
            {
                actions.push(Action::AuditionCue(id));
            }
            if ui
                .button("▶ Fire")
                .on_hover_text("Play this cue now without moving the playhead")
                .clicked()
            {
                actions.push(Action::FireSelected);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new(ty.icon()).size(theme::size::HEADING));
                let title = if cue.number.trim().is_empty() {
                    cue.name.clone()
                } else {
                    format!("{} · {}", cue.number, cue.name)
                };
                let kind = format!("{} cue", ty.label());
                // The kind keeps its place; the title gives way, cut with "…".
                let kind_w = ui
                    .painter()
                    .layout_no_wrap(
                        kind.clone(),
                        egui::FontId::proportional(theme::size::CAPTION),
                        theme::TEXT_WEAK,
                    )
                    .size()
                    .x;
                let room = (ui.available_width() - kind_w - theme::space::L).max(40.0);
                ui.scope(|ui| {
                    ui.set_max_width(room);
                    ui.add(
                        egui::Label::new(
                            RichText::new(title)
                                .size(theme::size::HEADING)
                                .strong()
                                .color(theme::TEXT_STRONG),
                        )
                        .truncate(),
                    );
                });
                ui.label(theme::caption(kind));
            });
        });
    });
}

/// The row of tabs; a click picks one.
fn tab_bar(ui: &mut Ui, parts: &[Part], tab: &mut Part) {
    ui.add_space(theme::space::XS);
    let line_y = ui
        .horizontal(|ui| {
            // (A frameless button has no padding of its own: the gap is the room.)
            ui.spacing_mut().item_spacing.x = theme::space::L + theme::space::S;
            for (n, p) in parts.iter().enumerate() {
                let chosen = *p == *tab;
                let text = RichText::new(p.label()).color(if chosen {
                    theme::TEXT_STRONG
                } else {
                    theme::TEXT_WEAK
                });
                let r = ui
                    .add(
                        egui::Button::new(text)
                            .frame(false)
                            .min_size(Vec2::new(0.0, theme::BUTTON_H + 4.0)),
                    )
                    .on_hover_text(format!("{} (Ctrl+{})", p.label(), n + 1));
                if chosen {
                    let rect = r.rect;
                    ui.painter().line_segment(
                        [
                            pos2(rect.left() + 2.0, rect.bottom()),
                            pos2(rect.right() - 2.0, rect.bottom()),
                        ],
                        Stroke::new(2.0, theme::ACCENT),
                    );
                } else if r.hovered() {
                    ui.painter().rect_filled(
                        r.rect.shrink2(Vec2::new(0.0, 3.0)),
                        CornerRadius::same(theme::radius::SMALL),
                        theme::HOVER.gamma_multiply(0.35),
                    );
                }
                #[cfg(test)]
                ui.data_mut(|d| {
                    d.get_temp_mut_or_default::<Vec<(Part, egui::Rect)>>(egui::Id::new(
                        "inspector_tabs",
                    ))
                    .push((*p, r.rect))
                });
                if r.clicked() {
                    *tab = *p;
                }
            }
        })
        .response
        .rect
        .bottom();
    let w = ui.max_rect();
    ui.painter().line_segment(
        [pos2(w.left(), line_y + 0.5), pos2(w.right(), line_y + 0.5)],
        Stroke::new(1.0, theme::BORDER),
    );
}

/// The paste dialog, when it is open: the groups that apply, ticked as last
/// time (all of them the first time).
pub(super) fn window(
    ctx: &egui::Context,
    show: &Show,
    st: &mut UiState,
    actions: &mut Vec<Action>,
    here: Option<crate::dock::Pane>,
) {
    if !st.inspector.pasting {
        return;
    }
    // Asked for in a pop-out that has gone: the main window has it.
    if let Some(p) = st.inspector.pasting_in
        && !st.layout.is_popped_out(p)
    {
        st.inspector.pasting_in = None;
    }
    if st.inspector.pasting_in != here {
        return;
    }
    let Some((from, ..)) = &st.inspector.copied else {
        st.inspector.pasting = false;
        return;
    };
    let picked = st.selection(show);
    let to: Vec<&CueKind> = picked
        .iter()
        .filter_map(|id| show.cue(*id))
        .map(|c| &c.kind)
        .collect();
    let groups = props::groups_for(&from.kind, &to);
    let ticked = st
        .inspector
        .ticked
        .get_or_insert_with(|| PropGroup::ALL.to_vec());
    let mut open = true;
    egui::Window::new("Paste properties")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let onto = match to.len() {
                1 => "the selected cue".to_string(),
                n => format!("the {n} selected cues"),
            };
            ui.label(format!("From {} onto {onto}:", cue_label(from)));
            ui.add_space(theme::space::S);
            egui::Grid::new("paste_groups")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    for g in &groups {
                        let mut on = ticked.contains(g);
                        let r = ui.checkbox(&mut on, g.label());
                        #[cfg(test)]
                        ui.data_mut(|d| {
                            d.get_temp_mut_or_default::<Vec<(PropGroup, egui::Rect)>>(
                                egui::Id::new("paste_boxes"),
                            )
                            .push((*g, r.rect))
                        });
                        if r.changed() {
                            if on {
                                ticked.push(*g);
                            } else {
                                ticked.retain(|x| x != g);
                            }
                        }
                        let n = to.iter().filter(|k| g.applies(&from.kind, k)).count();
                        let words = if n < to.len() {
                            format!("{} (onto {n} of them)", g.words())
                        } else {
                            g.words().to_string()
                        };
                        ui.label(RichText::new(words).weak().small());
                        ui.end_row();
                    }
                });
            if groups.is_empty() {
                ui.label(RichText::new("Nothing of it applies to these cues.").weak());
            }
            ui.add_space(theme::space::M);
            ui.horizontal(|ui| {
                let chosen: Vec<PropGroup> = groups
                    .iter()
                    .copied()
                    .filter(|g| ticked.contains(g))
                    .collect();
                let paste = ui.add_enabled(
                    !chosen.is_empty(),
                    egui::Button::new("Paste").fill(theme::ACCENT_FILL),
                );
                #[cfg(test)]
                ui.data_mut(|d| d.insert_temp(egui::Id::new("paste_button"), paste.rect));
                if paste.clicked() {
                    // (The groups not offered this time stay as they were ticked.)
                    let mut keep: Vec<PropGroup> = ticked
                        .iter()
                        .copied()
                        .filter(|g| !groups.contains(g))
                        .collect();
                    keep.extend(chosen.iter().copied());
                    *ticked = keep;
                    actions.push(Action::Inspector(Do::PasteProperties(chosen)));
                }
                if ui.button("Cancel").clicked() {
                    actions.push(Action::Inspector(Do::CancelPaste));
                }
            });
        });
    if !open {
        st.inspector.pasting = false;
    }
}

/// Settings ▸ Show ▸ Cue templates: pick a kind, edit its template with the
/// inspector's tabs, or put it back to NewQ's own settings.
pub(super) fn templates_section(
    ui: &mut Ui,
    show: &mut Show,
    engine: &mut Engine,
    st: &mut UiState,
    actions: &mut Vec<Action>,
) {
    settings::section(ui, &settings::TEMPLATES.heading(), |ui| {
        settings::hint(
            ui,
            "New cues of a kind start with its template's settings: fades, layer, levels, \
             geometry, effects, triggers. Each keeps its own number, name, file and target. \
             A cue's right-click menu makes it the template for its kind.",
        );
        let kind = *st.inspector.template_kind.get_or_insert(CueType::Video);
        ui.horizontal(|ui| {
            ui.label("Kind");
            egui::ComboBox::from_id_salt("template_kind")
                .selected_text(format!("{} {}", kind.icon(), kind.label()))
                .show_ui(ui, |ui| {
                    for k in TEMPLATE_KINDS {
                        let set = if show.template(k).is_some() {
                            "  •"
                        } else {
                            ""
                        };
                        let r = ui.selectable_label(
                            k == kind,
                            format!("{} {}{set}", k.icon(), k.label()),
                        );
                        if r.clicked() {
                            st.inspector.template_kind = Some(k);
                        }
                    }
                });
            if show.template(kind).is_some() {
                let r = ui
                    .button("Reset to NewQ's defaults")
                    .on_hover_text("Forget this template: new cues start as NewQ makes them");
                #[cfg(test)]
                ui.data_mut(|d| d.insert_temp(egui::Id::new("template_reset"), r.rect));
                if r.clicked() {
                    actions.push(Action::Inspector(Do::ResetTemplate(kind)));
                }
            }
        });
        let Some(idx) = show
            .templates
            .iter()
            .position(|t| t.kind.is_known() && t.kind.cue_type() == kind)
        else {
            ui.label(
                RichText::new(format!(
                    "New {} cues start with NewQ's own settings.",
                    kind.label().to_lowercase()
                ))
                .weak(),
            );
            let r = ui.button("Make a template").on_hover_text(
                "Start from NewQ's own settings and change what new cues of this kind should have",
            );
            #[cfg(test)]
            ui.data_mut(|d| d.insert_temp(egui::Id::new("template_make"), r.rect));
            if r.clicked() {
                actions.push(Action::Inspector(Do::NewTemplate(kind)));
            }
            return;
        };
        let mut tab = st.inspector.tab(kind);
        tab_bar(ui, parts_of(kind), &mut tab);
        st.inspector.set_tab(kind, tab);
        ui.add_space(theme::space::S);
        let cx = {
            let show: &Show = show;
            FormCx::of(ui, show, engine, st, &show.templates[idx], None)
        };
        ui.push_id(("template", kind.label()), |ui| {
            cue_form(ui, &mut show.templates[idx], &cx, engine, st, actions, tab);
        });
    });
}

#[cfg(test)]
mod tests;
