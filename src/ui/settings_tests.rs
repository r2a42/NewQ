//! The settings pages drawn in the whole window (both interfaces) at
//! 1280×760 and driven with the mouse: each setting that moved in 0.27 is on
//! its new page and saves to the field it always did, and nothing on disk
//! changes for the move.

use super::*;
use crate::prefs::Prefs;
use egui::{Event, PointerButton, Pos2, RawInput, Rect, vec2};

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Win {
    ctx: egui::Context,
    e: Engine,
    t: f64,
}

impl Win {
    fn new() -> Win {
        Win {
            ctx: egui::Context::default(),
            e: Engine::for_tests(),
            t: 1.0,
        }
    }

    fn frame(&mut self, show: &mut Show, st: &mut UiState, events: Vec<Event>) {
        self.t += 1.0 / 60.0;
        self.ctx.data_mut(|d| {
            d.remove::<Vec<(String, Rect)>>(egui::Id::new("settings_rects"));
            d.remove::<Vec<String>>(egui::Id::new("settings_sections"));
        });
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(self.t),
            events,
            ..Default::default()
        };
        let e = &mut self.e;
        let mut out = self
            .ctx
            .run_ui(input, |ui| super::super::draw(ui, show, e, st));
        out.textures_delta.clear();
    }

    fn settle(&mut self, show: &mut Show, st: &mut UiState) {
        for _ in 0..3 {
            self.frame(show, st, vec![]);
        }
    }

    fn find(&self, name: &str) -> Option<Rect> {
        self.ctx
            .data(|d| d.get_temp::<Vec<(String, Rect)>>(egui::Id::new("settings_rects")))
            .unwrap_or_default()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r)
    }

    /// A point over the sidebar: a row of it in sight.
    fn sidebar_spot(&self) -> Option<Pos2> {
        self.ctx
            .data(|d| d.get_temp::<Vec<(String, Rect)>>(egui::Id::new("settings_rects")))
            .unwrap_or_default()
            .into_iter()
            .find(|(n, r)| n.starts_with("page:") && r.is_positive())
            .map(|(_, r)| r.center())
    }

    fn sections(&self) -> Vec<String> {
        self.ctx
            .data(|d| d.get_temp::<Vec<String>>(egui::Id::new("settings_sections")))
            .unwrap_or_default()
    }

    fn click_at(&mut self, show: &mut Show, st: &mut UiState, p: Pos2) {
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

    /// Click the control `name`, scrolling the page (or the sidebar) to it
    /// if it is out of sight.
    fn press(&mut self, show: &mut Show, st: &mut UiState, name: &str) {
        let r = self.reveal(show, st, name);
        self.click_at(show, st, r.center());
    }

    /// Drag the control `name` by `dx` points (a number's field), scrolling
    /// it into sight first.
    fn drag(&mut self, show: &mut Show, st: &mut UiState, name: &str, dx: f32) {
        let from = self.reveal(show, st, name).center();
        let b = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(show, st, vec![Event::PointerMoved(from)]);
        self.frame(show, st, vec![b(from, true)]);
        for i in 1..=8 {
            let p = from + vec2(dx * i as f32 / 8.0, 0.0);
            self.frame(show, st, vec![Event::PointerMoved(p)]);
        }
        self.frame(show, st, vec![b(from + vec2(dx, 0.0), false)]);
        self.settle(show, st);
    }

    /// Where the control `name` is, scrolled into sight.
    fn reveal(&mut self, show: &mut Show, st: &mut UiState, name: &str) -> Rect {
        // Down the page first, then back up (it may have been scrolled past).
        for i in 0..45 {
            match self.find(name) {
                Some(r) if r.is_positive() => break,
                Some(_) => {
                    // Over the sidebar for one of its rows, else over the page.
                    let at = if name.starts_with("page:") {
                        self.sidebar_spot()
                    } else {
                        None
                    }
                    .unwrap_or(Pos2::new(SIZE.x * 0.6, SIZE.y * 0.5));
                    self.frame(show, st, vec![Event::PointerMoved(at)]);
                    self.frame(
                        show,
                        st,
                        vec![Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: vec2(0.0, if i < 20 { -80.0 } else { 80.0 }),
                            phase: egui::TouchPhase::Move,
                            modifiers: Default::default(),
                        }],
                    );
                    self.settle(show, st);
                }
                None => break,
            }
        }
        let r = self
            .find(name)
            .filter(|r| r.is_positive())
            .unwrap_or_else(|| panic!("{name} isn't in sight"));
        assert!(
            Rect::from_min_size(Pos2::ZERO, SIZE).contains_rect(r),
            "{name} is in the window: {r:?}"
        );
        r
    }

    /// Go to `page` the way someone would: its row in the sidebar.
    fn go_to(&mut self, show: &mut Show, st: &mut UiState, page: SettingsPage) {
        self.press(show, st, &format!("page:{}", page.label()));
        assert_eq!(st.settings_page, page);
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("newq_settings_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The window with the settings open, this computer's settings kept in `dir`.
fn window(modern: bool, prefs: Prefs, dir: &std::path::Path) -> (Win, Show, UiState) {
    let mut st = UiState {
        prefs,
        ..UiState::default()
    };
    st.prefs.new_layout = modern;
    st.layout_dir = Some(dir.to_path_buf());
    st.layout.open(Pane::Settings);
    let mut show = Show::default();
    let mut w = Win::new();
    w.settle(&mut show, &mut st);
    (w, show, st)
}

/// What is in `prefs.json`: exactly `want` as NewQ writes it.
fn saved_is(dir: &std::path::Path, want: &Prefs, what: &str) {
    assert_eq!(&Prefs::load(dir), want, "{what}");
    let text = std::fs::read_to_string(dir.join("prefs.json")).unwrap();
    assert_eq!(text, serde_json::to_string(want).unwrap(), "{what}");
}

#[test]
fn the_sidebar_says_what_is_saved_in_the_show_and_what_stays_here() {
    for modern in [false, true] {
        let dir = scratch(&format!("sidebar_{modern}"));
        let (mut w, mut show, mut st) = window(modern, Prefs::default(), &dir);
        // Every page has its row (the sidebar scrolls when the window is
        // short), and those in sight are in the order of `ALL`.
        let rows: Vec<Rect> = SettingsPage::ALL
            .iter()
            .map(|p| {
                w.find(&format!("page:{}", p.label()))
                    .unwrap_or_else(|| panic!("modern {modern}: {p:?} has a row"))
            })
            .filter(|r| r.is_positive())
            .collect();
        assert!(rows.len() > 6, "modern {modern}: {} in sight", rows.len());
        assert!(rows.windows(2).all(|r| r[0].top() < r[1].top()));
        // Each page opens from its row and draws its sections.
        for page in SettingsPage::ALL {
            w.go_to(&mut show, &mut st, page);
            for s in settings::SECTIONS.iter().filter(|s| s.page == page) {
                assert!(
                    w.sections().contains(&s.heading()),
                    "modern {modern}: {:?} on {page:?}",
                    s.name
                );
            }
        }
        // Clicking around changed nothing that is kept.
        assert!(!dir.join("prefs.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_timeline_editor_comes_first_on_the_interface_page() {
    let dir = scratch("timeline_first");
    let (mut w, mut show, mut st) = window(false, Prefs::default(), &dir);
    w.go_to(&mut show, &mut st, SettingsPage::Interface);
    let seen = w.sections();
    assert_eq!(
        seen.first(),
        Some(&settings::TIMELINE_EDITOR.heading()),
        "{seen:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn each_moved_setting_is_on_its_new_page_and_saves_to_its_own_field() {
    for modern in [false, true] {
        let dir = scratch(&format!("moved_{modern}"));
        // Programs and decoding start ticked: clicking them unticks, which
        // puts the process-wide switches where every other test expects them.
        let start = Prefs {
            allow_scripts: true,
            hw_decode: true,
            ..Prefs::default()
        };
        let (mut w, mut show, mut st) = window(modern, start.clone(), &dir);
        let mut want = st.prefs.clone();

        // This computer: Power, Decoding, Allowed here.
        w.go_to(&mut show, &mut st, SettingsPage::ThisComputer);
        w.press(&mut show, &mut st, "keep_awake");
        want.let_computer_sleep = true;
        saved_is(&dir, &want, "keep awake");
        w.press(&mut show, &mut st, "hw_decode");
        want.hw_decode = false;
        saved_is(&dir, &want, "decoding");
        w.press(&mut show, &mut st, "allow_hosting");
        want.allow_hosting = true;
        saved_is(&dir, &want, "streaming server");
        w.press(&mut show, &mut st, "allow_scripts");
        want.allow_scripts = false;
        saved_is(&dir, &want, "programs");
        // The logs are there too.
        assert!(
            w.sections()
                .contains(&settings::RECOVERY_AND_LOGS.heading())
        );

        // Interface: the previews and the rate written on the display (which
        // was a tick in every Preview pane's header).
        w.go_to(&mut show, &mut st, SettingsPage::Interface);
        w.press(&mut show, &mut st, "fps_on_output");
        want.fps_on_output = true;
        saved_is(&dir, &want, "fps on the display");
        w.press(&mut show, &mut st, "previews:off");
        want.previews_off = true;
        saved_is(&dir, &want, "previews off");
        w.press(&mut show, &mut st, "previews:on");
        want.previews_off = false;
        saved_is(&dir, &want, "previews on");

        // And the interface itself, which the page goes on showing.
        let other = if modern {
            "interface:classic"
        } else {
            "interface:new"
        };
        w.press(&mut show, &mut st, other);
        want.new_layout = !modern;
        saved_is(&dir, &want, "the interface");
        assert!(st.settings_open() && st.settings_page == SettingsPage::Interface);
        w.settle(&mut show, &mut st);
        assert!(
            w.find(if modern {
                "interface:new"
            } else {
                "interface:classic"
            })
            .is_some(),
            "the page is still drawn in the other interface"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A `prefs.json` as 0.26 writes it, with every setting the pages show away
/// from its default.
const PREFS_0_26: &str = r#"{"hw_decode":true,"show_mode":false,"allow_scripts":true,"allow_hosting":true,"let_computer_sleep":true,"fps_on_output":true,"new_layout":true,"preview_cap":"Fps15","preview_size":"Half","preview_strictness":"Strict","previews_off":true,"timeline_layout":"Workspace","timeline_follow":"Centre"}"#;

#[test]
fn a_prefs_file_and_a_show_from_0_26_are_read_and_written_byte_for_byte() {
    // Prefs: read, every page drawn in both interfaces, written again.
    let dir = scratch("round_trip");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("prefs.json"), PREFS_0_26).unwrap();
    let prefs = Prefs::load(&dir);
    assert_ne!(prefs, Prefs::default(), "it was read");
    assert_eq!(serde_json::to_string(&prefs).unwrap(), PREFS_0_26);

    // A show with something on every page, saved as a file.
    let mut show = Show {
        name: "Opening night".into(),
        ..Show::default()
    };
    let d = show.outputs[0].id;
    show.add_sub_display(d);
    show.add_audio_output();
    show.remote.osc = true;
    show.remote.web = true;
    show.sync.audio_ms = 40;
    show.panic_fade = 2.5;
    show.library_folders = vec!["/Content/Looks".into()];
    let c = show.make_cue(CueType::Text, None, 0);
    show.cues.push(c);
    let file = dir.join("show.newq");
    show.save(&file).unwrap();
    let before = std::fs::read(&file).unwrap();
    let mut show = Show::load(&file).unwrap();

    for modern in [false, true] {
        let mut st = UiState {
            prefs: prefs.clone(),
            ..UiState::default()
        };
        st.prefs.new_layout = modern;
        st.layout_dir = Some(dir.clone());
        st.show_path = Some(file.clone());
        st.layout.open(Pane::Settings);
        let mut w = Win::new();
        w.settle(&mut show, &mut st);
        for page in SettingsPage::ALL {
            w.go_to(&mut show, &mut st, page);
        }
    }
    // Nothing was written by looking, and what is there is what was.
    assert_eq!(
        std::fs::read_to_string(dir.join("prefs.json")).unwrap(),
        PREFS_0_26
    );
    let again = dir.join("again.newq");
    show.save(&again).unwrap();
    assert_eq!(
        std::fs::read(&again).unwrap(),
        before,
        "the show is the same"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_go_guard_is_turned_on_and_off_on_the_show_page_with_the_mouse() {
    for modern in [false, true] {
        let dir = scratch(&format!("go_guard_{modern}"));
        let (mut w, mut show, mut st) = window(modern, Prefs::default(), &dir);
        w.go_to(&mut show, &mut st, SettingsPage::Show);
        assert!(w.find("go_guard_ms").is_none(), "no time while it is off");
        w.press(&mut show, &mut st, "go_guard");
        assert_eq!(show.go_guard_ms, settings::GO_GUARD_DEFAULT_MS);
        assert!(
            w.find("go_guard_ms").is_some(),
            "its time is drawn while it is on"
        );
        w.press(&mut show, &mut st, "go_guard");
        assert_eq!(show.go_guard_ms, 0, "modern {modern}");
        // The show's setting: nothing kept on this computer.
        assert!(!dir.join("prefs.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn ltc_is_followed_from_the_midi_page_and_its_input_is_this_computers() {
    for modern in [false, true] {
        let dir = scratch(&format!("ltc_{modern}"));
        let (mut w, mut show, mut st) = window(modern, Prefs::default(), &dir);
        w.go_to(&mut show, &mut st, SettingsPage::Midi);
        // Timecode is there whether MIDI is listened to or not; the input is
        // this computer's, on its page.
        assert!(w.sections().contains(&settings::TIMECODE.heading()));
        assert!(!w.sections().contains(&settings::LTC_INPUT.heading()));
        assert_eq!(
            settings::LTC_INPUT.path(),
            "Settings ▸ This computer ▸ LTC input"
        );
        // LTC alone; then MTC too (either).
        w.press(&mut show, &mut st, "follow_ltc");
        assert!(show.remote.ltc && !show.remote.mtc);
        w.press(&mut show, &mut st, "follow_mtc");
        assert!(show.remote.ltc && show.remote.mtc);
        // Following it saved nothing here: it is the show's.
        assert!(!dir.join("prefs.json").exists());
        // The channel is this computer's: dragged from 1 up, saved here, not in the show.
        let before = serde_json::to_string(&show).unwrap();
        w.go_to(&mut show, &mut st, SettingsPage::ThisComputer);
        assert!(w.sections().contains(&settings::LTC_INPUT.heading()));
        w.drag(&mut show, &mut st, "ltc_channel", 60.0);
        assert!(st.prefs.ltc_channel > 0, "modern {modern}");
        let want = Prefs {
            new_layout: modern,
            ltc_channel: st.prefs.ltc_channel,
            ..Prefs::default()
        };
        saved_is(&dir, &want, "the LTC channel");
        assert_eq!(serde_json::to_string(&show).unwrap(), before);
        // A follower of a show network says its own timecode is ignored.
        w.go_to(&mut show, &mut st, SettingsPage::Midi);
        assert!(w.find("timecode_ignored_here").is_none());
        w.e.net_set_mode(crate::engine::NetMode::Follower);
        w.settle(&mut show, &mut st);
        assert!(w.find("timecode_ignored_here").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn mtc_at_2997_is_counted_as_drop_frame_when_the_show_says_so() {
    for modern in [false, true] {
        let dir = scratch(&format!("mtc_drop_{modern}"));
        let (mut w, mut show, mut st) = window(modern, Prefs::default(), &dir);
        w.go_to(&mut show, &mut st, SettingsPage::Midi);
        assert!(w.find("mtc_drop").is_none(), "only while MTC is followed");
        w.press(&mut show, &mut st, "follow_mtc");
        assert!(!show.remote.mtc_drop, "non-drop unless asked");
        w.press(&mut show, &mut st, "mtc_drop");
        assert!(show.remote.mtc_drop, "modern {modern}");
        // The show's: nothing kept on this computer.
        assert!(!dir.join("prefs.json").exists());
        w.press(&mut show, &mut st, "mtc_drop");
        assert!(!show.remote.mtc_drop);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn an_ltc_channel_out_of_range_in_the_prefs_is_drawn() {
    // A hand-edited prefs file: the highest channel there is. Drawing the
    // page must not overflow adding one to it.
    for modern in [false, true] {
        let dir = scratch(&format!("ltc_far_{modern}"));
        let prefs = Prefs {
            ltc_channel: u16::MAX,
            ..Prefs::default()
        };
        let (mut w, mut show, mut st) = window(modern, prefs, &dir);
        w.go_to(&mut show, &mut st, SettingsPage::ThisComputer);
        assert!(w.find("ltc_channel").is_some());
        // (Drawn at the most the field offers, 64.)
        assert!(st.prefs.ltc_channel == u16::MAX || st.prefs.ltc_channel < 64);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
