//! A text cue on screen is drawn again only when what it is drawn from
//! changes: its words or style, a clock's time, or its font file arriving
//! on this computer (looked for through the finder, R20, only when the
//! finder's answers may have changed).

use super::*;
use crate::net::media::{Finder, Local, Transfer};
use crate::show::{CueKind, CueType, Show, TextFont};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// A show network's finder: the font file not here until `arrive`.
struct Fake {
    here: AtomicBool,
    generation: AtomicU64,
    /// Times `local` was asked.
    asked: AtomicU64,
    copy: PathBuf,
}

impl Finder for Fake {
    fn local(&self, _: &Path) -> Local {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.here.load(Ordering::SeqCst) {
            Local::Here(self.copy.clone())
        } else {
            Local::Transferring(Transfer::WAITING)
        }
    }
    fn facts(&self, _: &Path) -> Option<crate::net::store::manifest::Facts> {
        None
    }
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
}

fn tick_until(e: &mut Engine, show: &Show, what: &str, mut cond: impl FnMut(&Engine) -> bool) {
    let t0 = Instant::now();
    while !cond(e) {
        assert!(t0.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
        e.tick(show, 0.005);
    }
}

/// The picture on the display: its version and its pixels.
fn picture(e: &Engine, out: OutputId) -> Option<(u64, Arc<RgbaImage>)> {
    e.layers(out).iter().find_map(|l| match l.source {
        LayerSource::Image(img, v) => Some((v, img.clone())),
        _ => None,
    })
}

fn version(e: &Engine, out: OutputId) -> u64 {
    picture(e, out).map_or(0, |p| p.0)
}

/// Tick for about `secs` of real time (the drawing threads' time).
fn tick_for(e: &mut Engine, show: &Show, secs: f64) {
    let t0 = Instant::now();
    tick_until(e, show, "time", |_| t0.elapsed().as_secs_f64() >= secs);
}

fn text_cue(show: &mut Show, ty: CueType) -> CueId {
    let out = show.outputs[0].id;
    let mut c = show.make_cue(ty, None, 0);
    if let CueKind::Text(t) = &mut c.kind {
        t.media.transition = Transition::Cut;
        t.media.output = Some(out);
        if ty == CueType::Text {
            t.text = "iiii MMMM".into();
        }
    }
    let id = c.id;
    show.cues.push(c);
    id
}

#[test]
fn a_font_file_that_arrives_redraws_the_text_once() {
    let dir = crate::fonts::tests::test_dir("engine_arrives");
    let file = crate::fonts::tests::hack_file(&dir);
    let fake = Arc::new(Fake {
        here: AtomicBool::new(false),
        generation: AtomicU64::new(1),
        asked: AtomicU64::new(0),
        copy: file.clone(),
    });
    let mut e = Engine::for_tests();
    e.set_media_finder(Some(fake.clone()));
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let id = text_cue(&mut show, CueType::Text);
    if let CueKind::Text(t) = &mut show.cue_mut(id).unwrap().kind {
        t.media.file = PathBuf::from("/primary/show/fonts/Hack-Regular.ttf");
        t.font = TextFont::default();
    }
    e.fire(&show, id);
    tick_until(&mut e, &show, "on screen", |e| picture(e, out).is_some());
    // Drawn in NewQ's own font meanwhile, never a blank.
    let (v0, first) = picture(&e, out).unwrap();
    assert!(first.data.chunks(4).any(|p| p[3] > 0));
    // Ticks with nothing changed: no picture drawn, and the finder asked
    // only as often as its answers may have changed.
    tick_for(&mut e, &show, 0.3);
    assert_eq!(version(&e, out), v0);
    let asked = fake.asked.load(Ordering::SeqCst);
    assert!(asked <= 3, "asked {asked} times");
    // The file comes: drawn again, in its font.
    fake.here.store(true, Ordering::SeqCst);
    fake.generation.fetch_add(1, Ordering::SeqCst);
    tick_until(&mut e, &show, "redrawn", |e| version(e, out) > v0);
    tick_for(&mut e, &show, 0.3);
    let (v1, second) = picture(&e, out).unwrap();
    assert_eq!(v1, v0 + 1, "drawn again once");
    assert!(second.data != first.data, "in the file's font");
    let want = crate::text::render_with(
        match &show.cue(id).unwrap().kind {
            CueKind::Text(t) => t,
            _ => unreachable!(),
        },
        (second.width, second.height),
        Some(&file),
    );
    assert!(second.data == want.data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `tick_until`, with the engine's time held still (`dt` 0): a timer's
/// time can't move, so what changes its picture is its cue.
fn still_until(e: &mut Engine, show: &Show, what: &str, mut cond: impl FnMut(&Engine) -> bool) {
    let t0 = Instant::now();
    while !cond(e) {
        assert!(t0.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
        e.tick(show, 0.0);
    }
}

/// The image of the cue `id` as it plays.
fn image_of(e: &mut Engine, id: CueId) -> &mut ImageState {
    e.active
        .iter_mut()
        .find_map(|a| match &mut a.kind {
            ActiveKind::Image(img) if a.cue_id == id => Some(img),
            _ => None,
        })
        .expect("playing")
}

/// Whether the cue `id` has no picture being drawn (so its version can only
/// change for a new reason).
fn idle(e: &Engine, id: CueId) -> bool {
    e.active.iter().any(|a| {
        a.cue_id == id
            && matches!(&a.kind, ActiveKind::Image(img)
                if img.redraw.as_ref().is_none_or(|r| r.pending.is_none())
                    && img.live.as_ref().is_none_or(|l| l.pending.is_none()))
    })
}

fn text_of(show: &mut Show, id: CueId) -> &mut crate::show::TextCue {
    match &mut show.cue_mut(id).unwrap().kind {
        CueKind::Text(t) => t,
        _ => panic!("a text"),
    }
}

#[test]
fn a_timer_held_still_and_restyled_is_drawn_again_in_its_new_style() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let id = text_cue(&mut show, CueType::Timer);
    e.fire(&show, id);
    still_until(&mut e, &show, "on screen", |e| {
        picture(e, out).is_some() && idle(e, id)
    });
    // Held still: no new picture.
    let v0 = version(&e, out);
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(5));
        e.tick(&show, 0.0);
    }
    assert_eq!(version(&e, out), v0, "nothing changed");
    // An outline and letter spacing put on it while it runs.
    let t = text_of(&mut show, id);
    t.outline = Some(crate::show::TextOutline::default());
    t.letter_spacing = 0.1;
    still_until(&mut e, &show, "restyled", |e| version(e, out) > v0);
    // Drawn as the restyled cue is at the time it shows.
    let a = e.active.iter().find(|a| a.cue_id == id).unwrap();
    let elapsed = a.elapsed - a.lead;
    let CueKind::Text(t) = &show.cue(id).unwrap().kind else {
        panic!()
    };
    let now = crate::live_text::resolve(t, elapsed, (0, 0, 0)).expect("a timer");
    let (_, got) = picture(&e, out).unwrap();
    let want = crate::text::render_with(&now, (got.width, got.height), None);
    assert!(got.data == want.data, "drawn in its new style");
}

#[test]
fn a_typed_text_is_drawn_again_only_when_it_changes() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let typed = text_cue(&mut show, CueType::Text);
    e.fire(&show, typed);
    tick_until(&mut e, &show, "on screen", |e| {
        picture(e, out).is_some() && idle(e, typed)
    });
    let v = version(&e, out);
    tick_for(&mut e, &show, 0.3);
    assert_eq!(version(&e, out), v);
    // Its spans changed: drawn again.
    text_of(&mut show, typed).spans = vec![crate::show::TextSpan {
        from: 0,
        to: 4,
        bold: Some(true),
        ..Default::default()
    }];
    tick_until(&mut e, &show, "bold", |e| version(e, out) > v);
}

/// A receiver whose drawing thread has died without a picture (as one that
/// panicked leaves it).
fn dead() -> Receiver<Result<RgbaImage, String>> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    drop(tx);
    rx
}

#[test]
fn a_drawing_thread_that_died_doesnt_freeze_the_text() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let id = text_cue(&mut show, CueType::Text);
    e.fire(&show, id);
    tick_until(&mut e, &show, "on screen", |e| {
        picture(e, out).is_some() && idle(e, id)
    });
    let v0 = version(&e, out);
    // Restyled; its drawing dies.
    text_of(&mut show, id).italic = true;
    e.tick(&show, 0.005);
    let rd = image_of(&mut e, id).redraw.as_mut().unwrap();
    assert!(rd.pending.is_some(), "being drawn");
    rd.pending = Some(dead());
    e.tick(&show, 0.005);
    assert!(
        image_of(&mut e, id)
            .redraw
            .as_ref()
            .unwrap()
            .pending
            .is_none()
    );
    // Not started again and again for the same look.
    for _ in 0..10 {
        e.tick(&show, 0.005);
        assert!(
            image_of(&mut e, id)
                .redraw
                .as_ref()
                .unwrap()
                .pending
                .is_none()
        );
    }
    assert_eq!(version(&e, out), v0);
    // A later change is drawn.
    text_of(&mut show, id).letter_spacing = 0.2;
    tick_until(&mut e, &show, "drawn again", |e| version(e, out) > v0);
}

#[test]
fn a_timers_drawing_thread_that_died_doesnt_freeze_it() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let id = text_cue(&mut show, CueType::Timer);
    e.fire(&show, id);
    still_until(&mut e, &show, "on screen", |e| {
        picture(e, out).is_some() && idle(e, id)
    });
    let v0 = version(&e, out);
    text_of(&mut show, id).italic = true;
    e.tick(&show, 0.0);
    let live = image_of(&mut e, id).live.as_mut().unwrap();
    assert!(live.pending.is_some(), "being drawn");
    live.pending = Some(dead());
    e.tick(&show, 0.0);
    assert!(
        image_of(&mut e, id)
            .live
            .as_ref()
            .unwrap()
            .pending
            .is_none()
    );
    for _ in 0..10 {
        e.tick(&show, 0.0);
        assert!(
            image_of(&mut e, id)
                .live
                .as_ref()
                .unwrap()
                .pending
                .is_none()
        );
    }
    assert_eq!(version(&e, out), v0);
    text_of(&mut show, id).letter_spacing = 0.2;
    still_until(&mut e, &show, "drawn again", |e| version(e, out) > v0);
}

#[test]
fn a_first_drawing_that_died_ends_the_cue_and_says_so() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let id = text_cue(&mut show, CueType::Text);
    e.fire(&show, id);
    let img = image_of(&mut e, id);
    assert!(img.loader.is_some(), "its first picture is being drawn");
    img.loader = Some(dead());
    e.tick(&show, 0.005);
    assert!(
        !e.active.iter().any(|a| a.cue_id == id),
        "ended, not frozen"
    );
    assert!(
        e.messages
            .iter()
            .any(|(_, m)| m.contains("Image cue failed")),
        "{:?}",
        e.messages
    );
}

#[test]
fn a_drawing_that_couldnt_start_is_said_and_tried_again_once() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let id = text_cue(&mut show, CueType::Text);
    e.fire(&show, id);
    tick_until(&mut e, &show, "on screen", |e| {
        picture(e, out).is_some() && idle(e, id)
    });
    let v0 = version(&e, out);
    let failed = || {
        let (tx, rx) = crossbeam_channel::bounded(1);
        tx.send(Err("no thread".to_string())).unwrap();
        rx
    };
    image_of(&mut e, id).redraw.as_mut().unwrap().pending = Some(failed());
    e.tick(&show, 0.005);
    assert!(e.messages.iter().any(|(_, m)| m.contains("no thread")));
    // Tried again: drawn.
    tick_until(&mut e, &show, "drawn again", |e| version(e, out) > v0);
    // A second failure in a row isn't retried for ever.
    tick_until(&mut e, &show, "idle", |e| idle(e, id));
    let rd = image_of(&mut e, id).redraw.as_mut().unwrap();
    rd.retried = true;
    rd.pending = Some(failed());
    e.tick(&show, 0.005);
    for _ in 0..10 {
        e.tick(&show, 0.005);
        assert!(
            image_of(&mut e, id)
                .redraw
                .as_ref()
                .unwrap()
                .pending
                .is_none()
        );
    }
}
