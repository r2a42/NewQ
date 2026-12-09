//! The "live and generated pictures" settings in the whole window at
//! 1280×760, in both interfaces, by mouse: a shader cue added from the Cue
//! menu, its file's parameters and errors; a video's Deinterlace; a camera's
//! Play its sound.

use crate::engine::Engine;
use crate::show::shader::EXAMPLE;
use crate::show::{CueKind, CueType, Deinterlace, Show, TEST_PATTERN_DEVICE};
use crate::ui::{UiState, draw};
use egui::{Event, PointerButton, Pos2, RawInput, Rect, vec2};
use std::time::{Duration, Instant};

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
    spots: Vec<(String, Pos2)>,
}

impl Win {
    fn new(show: &mut Show, st: &mut UiState) -> Win {
        let mut w = Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
            spots: Vec::new(),
        };
        w.settle(show, st);
        w
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<Event>) {
        self.t += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        let e = &mut self.e;
        let mut out = self.ctx.run_ui(input, |ui| draw(ui, show, e, st));
        out.textures_delta.clear();
        self.spots = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    t.pos + t.galley.rect.center().to_vec2(),
                )),
                _ => None,
            })
            .collect();
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn has(&self, words: &str) -> bool {
        self.spots.iter().any(|(t, _)| t == words)
    }

    fn has_start(&self, words: &str) -> bool {
        self.spots.iter().any(|(t, _)| t.starts_with(words))
    }

    fn at(&self, words: &str) -> Pos2 {
        self.spots
            .iter()
            .rev()
            .find(|(t, _)| t == words)
            .map(|(_, p)| *p)
            .unwrap_or_else(|| {
                panic!(
                    "no {words:?} in {:?}",
                    self.spots.iter().map(|s| &s.0).collect::<Vec<_>>()
                )
            })
    }

    fn hover(&mut self, show: &mut Show, st: &mut UiState, words: &str) {
        let p = self.at(words);
        self.frame(show, st, vec![Event::PointerMoved(p)]);
        self.settle(show, st);
    }

    fn click_at(&mut self, show: &mut Show, st: &mut UiState, p: Pos2) {
        assert!(
            Rect::from_min_size(Pos2::ZERO, SIZE).contains(p),
            "{p:?} is in the window"
        );
        let b = |pressed| Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![Event::PointerMoved(p)]);
        self.frame(show, st, vec![b(true)]);
        self.frame(show, st, vec![b(false)]);
        self.settle(show, st);
    }

    fn click(&mut self, show: &mut Show, st: &mut UiState, words: &str) {
        let p = self.at(words);
        self.click_at(show, st, p);
    }

    /// Frames until `words` is drawn (a thread reads the file meanwhile).
    fn until(
        &mut self,
        show: &mut Show,
        st: &mut UiState,
        what: &str,
        cond: impl Fn(&Win) -> bool,
    ) {
        let t0 = Instant::now();
        while !cond(self) {
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "never: {what}: {:?}",
                self.spots
            );
            std::thread::sleep(Duration::from_millis(10));
            self.frame(show, st, vec![]);
        }
    }

    /// Turns the wheel over the text `words`.
    fn wheel(&mut self, show: &mut Show, st: &mut UiState, words: &str, down: f32) {
        let p = self.at(words);
        self.frame(show, st, vec![Event::PointerMoved(p)]);
        self.frame(
            show,
            st,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, down),
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
            }],
        );
        for _ in 0..30 {
            self.frame(show, st, vec![]);
        }
    }
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("newq_test_shader_ui_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn the_shader(show: &Show) -> &crate::show::ShaderCue {
    show.cues
        .iter()
        .find_map(|c| match &c.kind {
            CueKind::Shader(s) => Some(s),
            _ => None,
        })
        .expect("a shader cue")
}

#[test]
fn a_shader_cue_is_added_from_the_cue_menu_and_its_parameters_are_set_by_mouse() {
    let d = dir("add");
    let good = d.join("wash.wgsl");
    std::fs::write(&good, EXAMPLE).unwrap();
    let bad = d.join("bad.wgsl");
    std::fs::write(
        &bad,
        "fn shade(uv: vec2<f32>) -> vec4<f32> {\n    return 1.0;\n}\n",
    )
    .unwrap();
    for modern in [false, true] {
        let mut show = Show::default();
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        let mut w = Win::new(&mut show, &mut st);
        // Cue ▸ Add ▸ Shader.
        w.click(&mut show, &mut st, "Cue");
        w.hover(&mut show, &mut st, "Add");
        w.click(
            &mut show,
            &mut st,
            &format!("{} {}", CueType::Shader.icon(), CueType::Shader.label()),
        );
        let id = show.cues.last().expect("a cue").id;
        assert_eq!(
            st.selected,
            Some(id),
            "modern {modern}: the new cue is picked"
        );
        assert!(the_shader(&show).media.file.as_os_str().is_empty());
        w.settle(&mut show, &mut st);
        assert!(
            w.has("Shader file") && w.has("Choose a .wgsl file"),
            "modern {modern}"
        );
        // A file (as Browse… would set it): its parameters come up.
        let i = show.cue_index(id).unwrap();
        show.cues[i].kind.media_mut().unwrap().file = good.clone();
        w.until(&mut show, &mut st, "the file read", |w| {
            w.has("Compiles · 2 parameters")
        });
        assert!(w.has("glow") && w.has("tint"), "modern {modern}");
        // A click on the glow slider's track, near its right end (the
        // slider's value is drawn just after it): the cue's own value.
        let value = w
            .spots
            .iter()
            .filter(|(t, p)| {
                t.parse::<f32>().is_ok_and(|v| (v - 0.5).abs() < 1e-3)
                    && (p.y - w.at("glow").y).abs() < 4.0
            })
            .map(|(_, p)| *p)
            .next_back()
            .unwrap_or_else(|| panic!("the slider's value: {:?}", w.spots));
        w.click_at(&mut show, &mut st, value - vec2(30.0, 0.0));
        let glow = the_shader(&show).params.get("glow").copied();
        assert!(
            matches!(glow, Some(crate::show::ParamValue::Number(v)) if v > 0.5),
            "modern {modern}: {glow:?} {:?}",
            w.spots
        );
        // ↺ gives it back to the file.
        w.click(&mut show, &mut st, "↺");
        assert!(the_shader(&show).params.is_empty(), "modern {modern}");
        // A file with a mistake: said, with its line.
        show.cues[i].kind.media_mut().unwrap().file = bad.clone();
        w.until(&mut show, &mut st, "the mistake", |w| {
            w.has_start("⚠ It doesn't compile: line 2")
        });
        // The cue list says what it shows.
        let line = crate::ui::cue_target_text(&show, &show.cues[i]);
        assert!(line.starts_with("bad.wgsl  »"), "{line}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_fade_cue_offers_a_shader_cues_parameters_to_move() {
    let d = dir("fade");
    let good = d.join("wash.wgsl");
    std::fs::write(&good, EXAMPLE).unwrap();
    for modern in [false, true] {
        let mut show = Show::default();
        let mut sh = show.make_cue(CueType::Shader, Some(good.clone()), 0);
        sh.kind.media_mut().unwrap().file = good.clone();
        let target = sh.id;
        show.cues.push(sh);
        let mut fade = show.make_cue(CueType::Fade, None, 1);
        if let CueKind::Fade(f) = &mut fade.kind {
            f.target = Some(target);
        }
        let fade_id = fade.id;
        show.cues.push(fade);
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(fade_id);
        // (A shader's numbers are on a fade's Effects tab.)
        st.inspector
            .set_tab(CueType::Fade, crate::show::props::Part::Effects);
        let mut w = Win::new(&mut show, &mut st);
        w.until(&mut show, &mut st, "the shader's parameters", |w| {
            w.has("Shader parameters")
        });
        w.click(&mut show, &mut st, "glow");
        let CueKind::Fade(f) = &show.cue(fade_id).unwrap().kind else {
            panic!("a fade");
        };
        assert_eq!(
            f.shader.get("glow"),
            Some(&crate::show::ParamValue::Number(0.5)),
            "modern {modern}: ticked, from where it is"
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn deinterlace_and_a_cameras_sound_are_set_on_their_pages_by_mouse() {
    for modern in [false, true] {
        let mut show = Show::default();
        let v = show.make_cue(CueType::Video, Some("clip.mp4".into()), 0);
        let vid = v.id;
        show.cues.push(v);
        let mut st = UiState::default();
        st.prefs.new_layout = modern;
        st.selected = Some(vid);
        let mut w = Win::new(&mut show, &mut st);
        if !w.has("Deinterlace") {
            w.wheel(&mut show, &mut st, "Armed", -300.0);
        }
        assert!(w.has("Deinterlace"), "modern {modern}: {:?}", w.spots);
        w.click(&mut show, &mut st, "Automatic");
        w.click(&mut show, &mut st, "On");
        assert_eq!(
            show.cue(vid).unwrap().kind.media().unwrap().deinterlace,
            Deinterlace::On,
            "modern {modern}"
        );
        // A camera: its sound, off at first, with no volume to set.
        let mut c = show.make_cue(CueType::Camera, None, 1);
        if let CueKind::Camera(cam) = &mut c.kind {
            cam.device = TEST_PATTERN_DEVICE.into();
        }
        let cid = c.id;
        show.cues.push(c);
        st.selected = Some(cid);
        // (Its sound is on the Levels tab.)
        st.inspector
            .set_tab(CueType::Camera, crate::show::props::Part::Levels);
        let mut w = Win::new(&mut show, &mut st);
        assert!(
            w.has("Play its sound") && !w.has("Volume"),
            "modern {modern}"
        );
        w.click(&mut show, &mut st, "Play its sound");
        let CueKind::Camera(cam) = &show.cue(cid).unwrap().kind else {
            panic!("a camera");
        };
        assert!(cam.sound, "modern {modern}");
        assert!(w.has("Comes with the picture"), "modern {modern}");
        if !w.has("Volume") {
            w.wheel(&mut show, &mut st, "Play its sound", -300.0);
        }
        assert!(w.has("Volume") && w.has("Audio output"), "modern {modern}");
    }
}
