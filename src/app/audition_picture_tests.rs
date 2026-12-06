//! The audition's picture on the graphics card (lavapipe in CI): the house's
//! display, composited as its window draws it, is the same pixel for pixel
//! with a film auditioned on that display, and the audition's own picture
//! (its layers made into textures of its own, as `App::audition_picture`
//! does) shows the film.

use super::*;
use crate::audition::Audition;
use crate::engine::{AUDITION_INSTANCES, Engine};
use crate::media::audio::AudioOut;
use crate::render::pace_tests::{SIZE, frame_in, output_frame};
use crate::show::{CueId, CueType, Show};

fn gpu() -> Option<Gpu> {
    let gpu = Gpu::headless();
    assert!(
        gpu.is_some() || std::env::var_os("NEWQ_REQUIRE_GPU").is_none(),
        "no GPU"
    );
    gpu
}

type Textures = HashMap<u64, (Arc<LayerTexture>, u64)>;

/// The layers of `e` on `display`, made into textures as the main loop does,
/// once every one holds a picture (waited for, a condition).
fn layers_of(
    textures: &mut Textures,
    gpu: &Gpu,
    up: &upload::Uploader,
    e: &mut Engine,
    show: &Show,
    display: OutputId,
) -> Vec<OutputLayer> {
    let began = Instant::now();
    loop {
        e.tick(show, 0.0);
        let layers = e.layers(display);
        let want = layers.len();
        let live: HashSet<u64> = layers.iter().map(|l| l.instance).collect();
        textures.retain(|k, _| live.contains(k));
        let (mut waiting, mut slowest) = (false, None);
        let out = picture_layers(
            textures,
            gpu,
            Some(up),
            None,
            layers,
            &mut waiting,
            &mut slowest,
            &mut false,
        );
        while up.busy() {
            assert!(began.elapsed() < Duration::from_secs(30), "uploaded");
            std::thread::sleep(Duration::from_millis(2));
        }
        if want > 0 && out.len() == want && !waiting {
            return out;
        }
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the picture never came"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn group(layers: Vec<OutputLayer>) -> OutputGroup {
    OutputGroup {
        layers,
        geometry: Geometry {
            canvas: SIZE,
            warp: crate::gpu::IDENTITY,
            pin: crate::gpu::IDENTITY,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }
}

/// A show whose first display shows a red still (the house's), and a film
/// for the same display (the one auditioned).
fn show() -> Option<(Show, crate::media::ffmpeg::Ffmpeg, CueId, CueId, OutputId)> {
    let (ff, red) = crate::media::test_media("color_red.png")?;
    let (_, film) = crate::media::test_media("testsrc_10s.mp4")?;
    let mut show = Show::default();
    let display = show.outputs[0].id;
    let mut still = show.make_cue(CueType::Image, Some(red), 0);
    let mut f = show.make_cue(CueType::Video, Some(film), 1);
    // Both cut in: on screen whole at their first frame.
    for c in [&mut still, &mut f] {
        if let Some(m) = c.kind.media_mut() {
            m.output = Some(display);
            m.transition = crate::show::Transition::Cut;
            m.fade_in = 0.0;
        }
    }
    let ids = (still.id, f.id);
    show.cues.push(still);
    show.cues.push(f);
    Some((show, ff, ids.0, ids.1, display))
}

fn house(show: &Show, ff: crate::media::ffmpeg::Ffmpeg, still: CueId) -> Engine {
    let mut e = Engine::for_tests();
    e.ff = Some(ff);
    e.fire(show, still);
    e
}

#[test]
fn a_film_auditioned_on_a_display_changes_no_pixel_of_it_and_is_seen_in_the_audition() {
    let Some(gpu) = gpu() else { return };
    let Some((show, ff, still, film, display)) = show() else {
        return;
    };
    let up = upload::Uploader::start(gpu.clone()).expect("thread");

    // The house alone: its display shows the red still.
    let mut textures = Textures::new();
    let mut e = house(&show, ff.clone(), still);
    let alone = output_frame(
        &gpu,
        &[group(layers_of(
            &mut textures,
            &gpu,
            &up,
            &mut e,
            &show,
            display,
        ))],
    );
    let mid = ((SIZE.1 / 2 * SIZE.0 + SIZE.0 / 2) * 4) as usize;
    assert!(
        alone[mid] > 200 && alone[mid + 1] < 50,
        "red: {:?}",
        &alone[mid..mid + 4]
    );
    drop(e);

    // The house again, and the film auditioned on the same display.
    let mut textures = Textures::new();
    let mut e = house(&show, ff.clone(), still);
    let mut a = Audition::with_engine(
        Engine::for_audition(Some(ff), AudioOut::with_playing_device()),
        None,
    );
    a.cue(&show, &e, None, film);
    // Its first frame, in textures of its own (as the app keeps them).
    let mut seen = Textures::new();
    let began = Instant::now();
    let audition_layers = loop {
        a.tick(&show, &e, 1, 0, 0.0);
        let copy = a.show().expect("made").clone();
        let ae = a.engine_mut().expect("made");
        if ae
            .layers(display)
            .iter()
            .any(|l| matches!(l.source, LayerSource::Video(p) if p.current().is_some()))
        {
            break layers_of(&mut seen, &gpu, &up, ae, &copy, display);
        }
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the film never showed"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let ae = a.engine().unwrap();
    assert!(
        ae.layers(display)
            .iter()
            .all(|l| l.instance >= AUDITION_INSTANCES),
        "the audition's instances are numbered apart from the show's"
    );
    let with = output_frame(
        &gpu,
        &[group(layers_of(
            &mut textures,
            &gpu,
            &up,
            &mut e,
            &show,
            display,
        ))],
    );
    assert_eq!(alone, with, "the house's display changed under an audition");
    // The house's engine has its still alone.
    assert_eq!(e.layers(display).len(), 1);
    assert!(e.active.iter().all(|c| c.cue_id == still));

    // The audition's picture: the film (testsrc's colours), not the red still.
    let preview = frame_in(
        &gpu,
        &[group(audition_layers)],
        crate::gpu::Slot::single(crate::dock::AUDITION_PREVIEW),
    );
    assert_ne!(preview, alone, "the audition shows its own picture");
    let lit = preview
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 40 || p[1] > 40 || p[2] > 40)
        .count();
    assert!(lit > preview.len() / 8, "a picture, not black: {lit}");
    assert!(
        preview
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[1] > 150 && p[0] < 100),
        "the film's green is there (no red still there)"
    );
}
