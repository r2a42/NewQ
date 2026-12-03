//! The shader cue's page (`show::shader`): its file, what is wrong with it
//! if anything, and its parameters; and a fade cue's targets for a shader
//! cue's parameters. The file is read and checked by naga on a thread
//! (`Looks`), never on the main loop: the page shows what was last found.

use crate::shader::ShaderSource;
use crate::show::shader::{ParamDecl, ParamKind, ParamValue, ShaderCue};
use crate::show::{CueId, CueType};
use egui::{RichText, Ui};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::{Action, DialogFor, PREWAIT};

/// A shader file is read again this often while its page is up (it may be
/// edited beside NewQ).
const LOOK_EVERY: Duration = Duration::from_secs(2);

/// What is wrong with a shader's file, as last found.
#[derive(Clone)]
pub struct Look {
    pub source: Option<Arc<ShaderSource>>,
    /// It doesn't compile (naga's check).
    pub problem: Option<String>,
    /// It can't be read (missing, or on a show network not here yet).
    pub unread: Option<String>,
}

#[derive(Default)]
struct Entry {
    look: Option<Look>,
    asked: Option<Instant>,
    pending: Option<Receiver<Look>>,
}

/// Shader files' looks, by path, read on threads.
#[derive(Default)]
pub struct Looks(HashMap<PathBuf, Entry>);

impl Looks {
    /// What is known of `path` (asking again on a thread if it is time).
    pub fn of(&mut self, path: &Path, ctx: &egui::Context) -> Option<Look> {
        if path.as_os_str().is_empty() {
            return None;
        }
        let e = self.0.entry(path.to_path_buf()).or_default();
        if let Some(rx) = &e.pending {
            match rx.try_recv() {
                Ok(l) => {
                    e.look = Some(l);
                    e.pending = None;
                }
                Err(TryRecvError::Disconnected) => e.pending = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let due = e.asked.is_none_or(|t| t.elapsed() >= LOOK_EVERY);
        if e.pending.is_none() && due {
            e.asked = Some(Instant::now());
            let (tx, rx) = std::sync::mpsc::channel();
            let (p, ctx) = (path.to_path_buf(), ctx.clone());
            let started = std::thread::Builder::new()
                .name("shader-look".into())
                .spawn(move || {
                    let _said = crate::crash::OnPanic(|| log::warn!("looking at a shader stopped"));
                    // On a show network's follower, only through its store (R20).
                    let read = match crate::net::media::local_path(&p) {
                        crate::net::media::Local::Here(file) => ShaderSource::read(&file),
                        _ => Err("the file isn't on this computer yet".into()),
                    };
                    let look = match read {
                        Ok(src) => Look {
                            problem: crate::shader::check(&src).err(),
                            source: Some(Arc::new(src)),
                            unread: None,
                        },
                        Err(e) => Look {
                            source: None,
                            problem: None,
                            unread: Some(e),
                        },
                    };
                    let _ = tx.send(look);
                    ctx.request_repaint();
                });
            if started.is_ok() {
                e.pending = Some(rx);
            }
        }
        e.look.clone()
    }

    /// Its parameters as last read (none if not read yet).
    pub fn decls(&mut self, path: &Path, ctx: &egui::Context) -> Vec<ParamDecl> {
        self.of(path, ctx)
            .and_then(|l| l.source)
            .map(|s| s.decls.clone())
            .unwrap_or_default()
    }
}

/// What the shader cue's page says of what a shader file must hold.
pub const SHADER_WORDS: &str = "A WGSL shader file (WebGPU's shading language; GLSL and ISF \
     shaders aren't read). It needs fn shade(uv: vec2<f32>) -> vec4<f32>, giving the colour \
     at uv (0 to 1 across and down from the top left). newq.time is the cue's time in seconds \
     at its speed, newq.resolution the picture's size. A line // @param glow float 0.5 0 1 \
     (or color 1 0.5 0 1) makes a parameter, read as param_glow(), set here and moved by fade \
     cues. The file is read again each time the cue starts.";

/// The page's top part: the file, its problem, its parameters.
pub(super) fn inspector(
    ui: &mut Ui,
    id: CueId,
    s: &mut ShaderCue,
    looks: &mut Looks,
    actions: &mut Vec<Action>,
) {
    let look = looks.of(&s.media.file, ui.ctx());
    egui::Grid::new("shader")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Shader file");
            ui.horizontal(|ui| {
                let name = s
                    .media
                    .file
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "(none)".into());
                ui.label(RichText::new(name).strong())
                    .on_hover_text(SHADER_WORDS);
                if ui.button("Browse…").clicked() {
                    actions.push(Action::AskFile(DialogFor::BrowseFile(id, CueType::Shader)));
                }
            });
            ui.end_row();
            ui.label("");
            let state = match (&look, s.media.file.as_os_str().is_empty()) {
                (_, true) => RichText::new("Choose a .wgsl file").weak(),
                (None, false) => RichText::new("Reading the file…").weak(),
                (
                    Some(Look {
                        unread: Some(u), ..
                    }),
                    _,
                ) => RichText::new(format!("⚠ {u}")).color(PREWAIT),
                (
                    Some(Look {
                        problem: Some(p), ..
                    }),
                    _,
                ) => RichText::new(format!("⚠ It doesn't compile: {p}")).color(PREWAIT),
                (
                    Some(Look {
                        source: Some(src), ..
                    }),
                    _,
                ) => {
                    // What the graphics card made of it, once it has played.
                    match crate::shader::status(src.id) {
                        Some(Err(e)) => RichText::new(format!("⚠ {e}")).color(PREWAIT),
                        _ => RichText::new(format!(
                            "Compiles · {} parameter{}",
                            src.decls.len(),
                            if src.decls.len() == 1 { "" } else { "s" }
                        ))
                        .weak(),
                    }
                }
                (Some(_), _) => RichText::new("").weak(),
            };
            ui.label(state);
            ui.end_row();
            if let Some(src) = look.as_ref().and_then(|l| l.source.as_ref()) {
                for w in &src.warnings {
                    ui.label("");
                    ui.label(RichText::new(w).small().color(PREWAIT));
                    ui.end_row();
                }
                for d in &src.decls {
                    ui.label(&d.name);
                    ui.horizontal(|ui| {
                        let mut v = d.value_in(&s.params);
                        if edit_value(ui, d, &mut v) {
                            s.params.insert(d.name.clone(), v);
                        }
                        if s.params.contains_key(&d.name)
                            && ui
                                .small_button("↺")
                                .on_hover_text("Back to the file's own value")
                                .clicked()
                        {
                            s.params.remove(&d.name);
                        }
                    });
                    ui.end_row();
                }
            }
        });
}

/// A slider for a number, a colour button for a colour. True if changed.
fn edit_value(ui: &mut Ui, d: &ParamDecl, v: &mut ParamValue) -> bool {
    match (&d.kind, v) {
        (ParamKind::Number { min, max, .. }, ParamValue::Number(x)) => {
            // (The file's numbers are finite and in order: `declared`.)
            ui.add(egui::Slider::new(x, *min..=*max)).changed()
        }
        (ParamKind::Colour { .. }, ParamValue::Colour(c)) => {
            ui.color_edit_button_rgba_unmultiplied(c).changed()
        }
        _ => false,
    }
}

/// A fade cue's targets for a shader cue's parameters (`FadeCue::shader`):
/// a tick for each to move it, and where to.
pub fn fade_targets(
    ui: &mut Ui,
    decls: &[ParamDecl],
    values: &BTreeMap<String, ParamValue>,
    to: &mut BTreeMap<String, ParamValue>,
) {
    if decls.is_empty() {
        return;
    }
    ui.label(RichText::new("Shader parameters").strong());
    egui::Grid::new("fade_shader")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            for d in decls {
                let mut on = to.contains_key(&d.name);
                if ui.checkbox(&mut on, &d.name).changed() {
                    if on {
                        to.insert(d.name.clone(), d.value_in(values));
                    } else {
                        to.remove(&d.name);
                    }
                }
                ui.add_enabled_ui(on, |ui| {
                    let mut v = to
                        .get(&d.name)
                        .copied()
                        .unwrap_or_else(|| d.value_in(values));
                    if !v.same_kind(d.default_value()) {
                        v = d.value_in(values);
                    }
                    if edit_value(ui, d, &mut v) && on {
                        to.insert(d.name.clone(), v);
                    }
                });
                ui.end_row();
            }
        });
}

/// The cue list's line for a shader cue: its file and display.
pub fn target_text(s: &ShaderCue, displays: &str) -> String {
    let file = s
        .media
        .file
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "(no file)".into());
    format!("{file}  »  {displays}")
}

#[cfg(test)]
#[path = "shader_cue_tests.rs"]
mod tests;
