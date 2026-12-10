//! Content variants in the window (`show::variants`): the *Variants* section
//! of a cue's Basics tab (which set it follows, a file or words per choice),
//! the Settings ▸ Show ▸ *Variants* section (the sets and their choices) and
//! the choosers in the top bar, where a choice is switched while the show
//! runs (Show mode too: switching is operating, not editing).

use super::*;
use crate::show::variants::{CueVariants, Varies, varies};

/// The cue's section's heading.
pub(super) const HEADING: &str = "Variants";

/// What a switch does to a cue that is playing, said where choices are made.
pub(super) const PLAYING_WORDS: &str = "A cue playing when the choice changes plays on with \
     what it started with; the next time it starts, it plays the new choice's.";

/// What a set is, on the Settings page.
const SETTINGS_WORDS: &str = "Versions of the show's content, switched in one place: a set \
     such as Language (English, French, German) or Session (Morning, Afternoon) has one \
     choice in use. A video, sound, still or text cue can follow a set and give its own file \
     (or words) for some of its choices; for the others it plays its own.";

/// "No set" in the cue's chooser.
pub(super) const NO_SET: &str = "No set (its own file only)";

/// The set's name and the choices' as `(id, name)`.
fn sets_of(show: &Show) -> Vec<(u32, String)> {
    show.variants
        .iter()
        .map(|s| (s.id, s.name.clone()))
        .collect()
}

/// The section on the Basics tab of a cue that can vary (`varies`), outside
/// the cue's borrow. `missing`: the files the media check found missing.
pub(super) fn cue_section(
    ui: &mut Ui,
    show: &mut Show,
    idx: usize,
    missing: &HashSet<PathBuf>,
    actions: &mut Vec<Action>,
) {
    let Some(what) = varies(&show.cues[idx].kind) else {
        return;
    };
    let sets = sets_of(show);
    inspector::section(ui, HEADING, |ui| {
        if sets.is_empty() {
            ui.label(
                RichText::new(format!(
                    "To give this cue another file for each language, session or version of \
                     the show, make a variant set in {}.",
                    settings::VARIANTS.path()
                ))
                .weak(),
            );
            return;
        }
        let cue = &show.cues[idx];
        let (cue_id, ty) = (cue.id, cue.kind.cue_type());
        let follows = cue.follows();
        let mut pick = follows;
        egui::Grid::new(("cue_variants", cue_id.0))
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label("Follows");
                let shown = follows
                    .and_then(|f| sets.iter().find(|(id, _)| *id == f))
                    .map_or(NO_SET.to_string(), |(_, n)| n.clone());
                egui::ComboBox::from_id_salt(("variant_set", cue_id.0))
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut pick, None, NO_SET);
                        for (id, name) in &sets {
                            ui.selectable_value(&mut pick, Some(*id), name);
                        }
                    });
                ui.end_row();
            });
        if pick != follows {
            show.cues[idx].variants = pick.map(CueVariants::following);
        }
        let Some(set) = show.cues[idx].follows() else {
            return;
        };
        let Some(s) = show.variant_set(set).cloned() else {
            ui.label(
                RichText::new("The set it followed is gone: it plays its own file.")
                    .color(theme::WARNING),
            );
            return;
        };
        let in_use = s.active_choice();
        let own = match &show.cues[idx].kind {
            CueKind::Text(t) => t.text.clone(),
            k => k.media().map(|m| file_name(&m.file)).unwrap_or_default(),
        };
        let Some(v) = show.cues[idx].variants.as_mut() else {
            return;
        };
        egui::Grid::new(("cue_variant_choices", cue_id.0))
            .num_columns(3)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for c in &s.choices {
                    let name = if Some(c.id) == in_use {
                        RichText::new(format!("● {}", c.name)).strong()
                    } else {
                        RichText::new(&c.name)
                    };
                    ui.label(name).on_hover_text(if Some(c.id) == in_use {
                        "In use: the cue plays this when it starts"
                    } else {
                        "Not in use"
                    });
                    match what {
                        Varies::File => match v.file(c.id).cloned() {
                            Some(f) => {
                                let gone = missing.contains(&f);
                                let text = RichText::new(file_name(&f));
                                let text = if gone { text.color(theme::ERROR) } else { text };
                                file_cell(ui, text).on_hover_text(if gone {
                                    format!("Missing: {}", f.display())
                                } else {
                                    f.display().to_string()
                                });
                                ui.horizontal(|ui| {
                                    if ui.button("Change…").clicked() {
                                        actions.push(Action::AskFile(DialogFor::VariantFile(
                                            cue_id, c.id, ty,
                                        )));
                                    }
                                    if ui
                                        .small_button("×")
                                        .on_hover_text("Play its own file for this choice")
                                        .clicked()
                                    {
                                        v.files.remove(&c.id);
                                    }
                                });
                            }
                            None => {
                                file_cell(ui, RichText::new(format!("Its own: {own}")).weak())
                                    .on_hover_text(
                                        "Given nothing for this choice: it plays its own",
                                    );
                                if ui.button("Choose…").clicked() {
                                    actions.push(Action::AskFile(DialogFor::VariantFile(
                                        cue_id, c.id, ty,
                                    )));
                                }
                            }
                        },
                        Varies::Words => {
                            let mut words = v.words.get(&c.id).cloned().unwrap_or_default();
                            let r = ui.add(
                                egui::TextEdit::multiline(&mut words)
                                    .desired_rows(1)
                                    .desired_width(240.0)
                                    .hint_text(format!("Its own: {own}")),
                            );
                            if r.changed() {
                                if words.is_empty() {
                                    v.words.remove(&c.id);
                                } else {
                                    v.words.insert(c.id, words);
                                }
                            }
                            ui.label("");
                        }
                    }
                    ui.end_row();
                }
            });
        ui.label(RichText::new(PLAYING_WORDS).weak().small());
    });
}

/// What a name box says of a name another already has.
pub(super) const NAME_TAKEN: &str = "Another has that name";

/// A name box that keeps what is typed (`ui.data`, by `id`) and gives a new
/// name only when it is one no other has (`taken`) and isn't empty: a remote
/// names sets and choices by name, so two alike would be ambiguous.
fn name_box(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    name: &str,
    width: f32,
    taken: impl Fn(&str) -> bool,
) -> Option<String> {
    let id = egui::Id::new(id);
    let mut text: String = ui
        .data(|d| d.get_temp(id))
        .unwrap_or_else(|| name.to_string());
    let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(width));
    let bad = taken(&text) || text.trim().is_empty();
    if bad {
        ui.label(RichText::new(NAME_TAKEN).color(theme::ERROR).small());
    }
    if text == name || (!bad && !r.has_focus()) {
        ui.data_mut(|d| d.remove::<String>(id));
    } else {
        ui.data_mut(|d| d.insert_temp(id, text.clone()));
    }
    (!bad && text != name).then_some(text)
}

/// A file's cell in the choices' grid: wide enough to read a name, cut
/// short with "…" past that.
fn file_cell(ui: &mut Ui, text: RichText) -> egui::Response {
    ui.scope(|ui| {
        ui.set_min_width(FILE_COLUMN);
        ui.set_max_width(FILE_COLUMN);
        ui.add(egui::Label::new(text).truncate())
    })
    .inner
}

/// How wide the file names of the choices are.
const FILE_COLUMN: f32 = 200.0;

/// A file's name, for a narrow column (the whole path on hover).
fn file_name(f: &Path) -> String {
    f.file_name().map_or_else(
        || f.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Settings ▸ Show ▸ Variants: make, rename and delete sets and choices,
/// and choose the one in use.
pub(super) fn settings_section(ui: &mut Ui, show: &mut Show, actions: &mut Vec<Action>) {
    settings::section(ui, &settings::VARIANTS.heading(), |ui| {
        settings::hint(ui, SETTINGS_WORDS);
        let mut remove_set = None;
        let mut remove_choice = None;
        let mut add_choice = None;
        let followers = |show: &Show, set: u32| {
            show.cues
                .iter()
                .filter(|c| c.follows() == Some(set))
                .count()
        };
        for i in 0..show.variants.len() {
            let set = show.variants[i].id;
            let count = followers(show, set);
            let in_use = show.variants[i].active_choice();
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label("Set");
                    let name = show.variants[i].name.clone();
                    if let Some(new) = name_box(ui, ("set_name", set), &name, 180.0, |n| {
                        show.set_name_taken(set, n)
                    }) {
                        show.variants[i].name = new;
                    }
                    ui.label(
                        RichText::new(match count {
                            0 => "no cue follows it".to_string(),
                            1 => "1 cue follows it".to_string(),
                            n => format!("{n} cues follow it"),
                        })
                        .weak(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button("Remove set")
                            .on_hover_text(
                                "Its cues play their own files again; what they gave for its \
                                 choices goes too (Undo brings it back)",
                            )
                            .clicked()
                        {
                            remove_set = Some(set);
                        }
                    });
                });
                let many = show.variants[i].choices.len() > 1;
                for j in 0..show.variants[i].choices.len() {
                    let choice = show.variants[i].choices[j].id;
                    ui.horizontal(|ui| {
                        let r = ui
                            .radio(Some(choice) == in_use, "")
                            .on_hover_text("Put this choice in use");
                        if r.clicked() && Some(choice) != in_use {
                            actions.push(Action::ChooseVariant(set, choice));
                        }
                        let name = show.variants[i].choices[j].name.clone();
                        if let Some(new) =
                            name_box(ui, ("choice_name", choice), &name, 160.0, |n| {
                                show.choice_name_taken(set, choice, n)
                            })
                        {
                            show.variants[i].choices[j].name = new;
                        }
                        if many
                            && ui
                                .small_button("×")
                                .on_hover_text(
                                    "Take this choice out (what the cues gave for it goes too)",
                                )
                                .clicked()
                        {
                            remove_choice = Some((set, choice));
                        }
                        if Some(choice) == in_use {
                            ui.label(RichText::new("in use").color(theme::ACCENT));
                        }
                    });
                }
                if ui.button("+ Choice").clicked() {
                    add_choice = Some(set);
                }
            });
        }
        if let Some(set) = add_choice {
            show.add_variant_choice(set);
        }
        if let Some((set, choice)) = remove_choice {
            show.remove_variant_choice(set, choice);
        }
        if let Some(set) = remove_set {
            show.remove_variant_set(set);
        }
        if ui.button("+ Variant set").clicked() {
            show.add_variant_set();
        }
        if !show.variants.is_empty() {
            ui.label(RichText::new(PLAYING_WORDS).weak().small());
        }
    });
}

/// The choosers in the top bar (one per set, while the show has any): the
/// set's name and the choice in use, switched from the list. Greyed out on
/// a computer that follows a primary (the primary switches it) and while
/// Test Mode runs.
pub(super) fn top_bar(
    ui: &mut Ui,
    show: &Show,
    engine: &Engine,
    st: &UiState,
    actions: &mut Vec<Action>,
) {
    let locked = network::locked(st) || st.test_locked;
    // Right to left: the last set first, so they read in order.
    for s in show.variants.iter().rev() {
        // What plays (on a follower, the primary's choice; on a primary, the
        // show's copy is a moment behind a switch on its way).
        let in_use = engine.choice_in(show, s.id);
        let shown = in_use.map_or("?", |c| s.choice_name(c)).to_string();
        let r = ui.add_enabled_ui(!locked, |ui| {
            egui::ComboBox::from_id_salt(("top_variant", s.id))
                .selected_text(RichText::new(shown).strong())
                .show_ui(ui, |ui| {
                    for c in &s.choices {
                        if ui.selectable_label(Some(c.id) == in_use, &c.name).clicked()
                            && Some(c.id) != in_use
                        {
                            actions.push(Action::ChooseVariant(s.id, c.id));
                        }
                    }
                })
        });
        r.response.on_hover_text(format!(
            "{}: the choice in use. Cues started from now play its files. {}",
            s.name,
            if locked {
                "The primary switches it."
            } else {
                PLAYING_WORDS
            }
        ));
        ui.label(theme::caption(&s.name));
    }
}

/// Switch `set` to `choice` (the top bar, Settings, OSC, the web remote).
/// The engine does it: alone at once, on a primary at its command's shared
/// time on every computer. The show takes it when it is done (`taken`).
pub(crate) fn switch(
    show: &mut Show,
    engine: &mut Engine,
    st: &mut UiState,
    set: u32,
    choice: u32,
) {
    engine.follow_show_choices(show);
    engine.choose(show, set, choice);
    if engine.choice_in(show, set) == Some(choice) {
        taken(show, st, set, choice);
    }
}

/// A switch done: the show takes the choice (saved with it, and the show
/// reads as changed), but it is no step in the undo history, nor does it
/// clear what can be redone: a switch is operating, like moving the playhead.
pub(crate) fn taken(show: &mut Show, st: &mut UiState, set: u32, choice: u32) {
    // An edit the history hasn't seen yet (a control cue's Arm in the same
    // pass) stays a step of its own: the switch then rides with it, and an
    // undo of it keeps the choice all the same (`keep_choices`).
    let seen = st.history.started()
        && serde_json::to_string(show)
            .ok()
            .is_some_and(|before| st.history.is_current(&before));
    if !show.choose(set, choice) {
        return;
    }
    st.json_stale = true;
    if seen && let Ok(json) = serde_json::to_string(show) {
        st.history.absorb(json);
    }
}

/// What control cues asked of the show this pass (`Engine::take_show_edits`):
/// the edits first (an Arm is a step to undo), then the switches, which are
/// none (`taken`).
pub(crate) fn apply_show_edits(
    show: &mut Show,
    st: &mut UiState,
    edits: Vec<crate::engine::ShowEdit>,
) {
    use crate::engine::ShowEdit;
    let (switches, others): (Vec<ShowEdit>, Vec<ShowEdit>) = edits
        .into_iter()
        .partition(|e| matches!(e, ShowEdit::Choose(..)));
    for e in others {
        e.apply(show);
        st.json_stale = true;
    }
    for e in switches {
        if let ShowEdit::Choose(set, choice) = e {
            taken(show, st, set, choice);
        }
    }
}

/// An undo or redo is about to put `back` in place of `now`: it keeps the
/// choices in use `now` has (of the sets and choices `back` has too).
/// Whether any differed.
pub(crate) fn keep_choices(now: &Show, back: &mut Show) -> bool {
    // (An id given since the step is never given again.)
    let high = back.variant_high;
    back.keep_variant_high_of(now);
    let mut changed = back.variant_high != high;
    for (set, choice) in now.choices_in_use() {
        changed |= back.choose(set, choice);
    }
    changed
}

/// A Set variant control cue's rows (in its grid): the set, and the choice
/// it puts in use.
pub(super) fn set_variant_rows(
    ui: &mut Ui,
    c: &mut crate::show::ControlCue,
    sets: &[crate::show::VariantSet],
) {
    ui.label("Set");
    if sets.is_empty() {
        ui.label(
            RichText::new(format!(
                "The show has no variant sets: make one in {}.",
                settings::VARIANTS.path()
            ))
            .weak(),
        );
        ui.end_row();
        return;
    }
    let mut set = c.variant.as_ref().map(|p| p.set);
    let shown = set
        .and_then(|s| sets.iter().find(|x| x.id == s))
        .map_or("Choose…".to_string(), |s| s.name.clone());
    egui::ComboBox::from_id_salt("set_variant_set")
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for s in sets {
                ui.selectable_value(&mut set, Some(s.id), &s.name);
            }
        });
    ui.end_row();
    // Another set: its first choice to start with.
    if set != c.variant.as_ref().map(|p| p.set)
        && let Some(s) = set.and_then(|s| sets.iter().find(|x| x.id == s))
        && let Some(first) = s.choices.first()
    {
        c.variant = Some(crate::show::VariantPick::new(s.id, first.id));
    }
    let Some(pick) = c.variant.clone() else {
        return;
    };
    let Some(s) = sets.iter().find(|x| x.id == pick.set) else {
        return;
    };
    ui.label("To");
    let mut choice = pick.choice;
    egui::ComboBox::from_id_salt("set_variant_choice")
        .selected_text(s.choice_name(choice))
        .show_ui(ui, |ui| {
            for ch in &s.choices {
                ui.selectable_value(&mut choice, ch.id, &ch.name);
            }
        });
    ui.end_row();
    if choice != pick.choice
        && let Some(p) = &mut c.variant
    {
        p.choice = choice;
    }
}

/// What a Set variant control cue does, for the cue list ("Language »
/// French").
pub(crate) fn set_variant_words(show: &Show, c: &crate::show::ControlCue) -> String {
    match c.variant.as_ref().and_then(|p| {
        let s = show.variant_set(p.set)?;
        Some(format!("{} » {}", s.name, s.choice(p.choice)?.name))
    }) {
        Some(w) => w,
        None => "(no variant chosen)".into(),
    }
}
