//! A playing cue's blend mode and masks: copied from its cue as it plays,
//! its mask file read where this computer has it (R20: not before the show
//! network's finder says it is here and whole), a track matte found among
//! the display's layers and kept off it.

use super::*;
use crate::net::media::{Finder, Local, Transfer};
use crate::show::{BlendMode, CueType, MaskChannel, MaskPicture, MaskShape, Show};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

fn tick_until(e: &mut Engine, show: &Show, what: &str, mut cond: impl FnMut(&Engine) -> bool) {
    let t0 = Instant::now();
    while !cond(e) {
        assert!(t0.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
        e.tick(show, 0.005);
    }
}

fn shape_cue(show: &mut Show) -> CueId {
    let mut c = show.make_cue(CueType::Shape, None, show.cues.len());
    let m = c.kind.media_mut().unwrap();
    m.transition = crate::show::Transition::Cut;
    m.fade_in = 0.0;
    let id = c.id;
    show.cues.push(c);
    id
}

/// A grey ramp across, written as a PNG.
fn ramp_png(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("ramp.png");
    let img = image::RgbaImage::from_fn(64, 8, |x, _| {
        let v = (x * 4) as u8;
        image::Rgba([v, v, v, 255])
    });
    img.save(&path).unwrap();
    path
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("newq_mask_{name}_{}", std::process::id()))
}

#[test]
fn a_mask_file_is_read_and_follows_the_cue_and_edits_show_at_once() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let png = ramp_png(&temp("read"));
    let id = shape_cue(&mut show);
    {
        let m = show.cue_mut(id).unwrap().kind.media_mut().unwrap();
        m.blend = BlendMode::Screen;
        m.mask.picture = Some(MaskPicture::file(png.clone()));
    }
    e.fire(&show, id);
    tick_until(&mut e, &show, "the mask read", |e| {
        e.layers(out)
            .first()
            .is_some_and(|l| l.mix.image.is_ready())
    });
    let layers = e.layers(out);
    let l = &layers[0];
    assert_eq!(l.mix.blend, BlendMode::Screen);
    let img = l.mix.image.image.as_ref().unwrap();
    assert_eq!((img.width, img.height), (64, 8));
    // Its light as written: the ramp.
    assert_eq!(img.data[4 * 10], 40);
    let v = l.mix.image.version;
    drop(layers);
    // Edited while it plays: a shape mask and another mode, at the next tick.
    {
        let m = show.cue_mut(id).unwrap().kind.media_mut().unwrap();
        m.blend = BlendMode::Multiply;
        m.mask.shape = Some(MaskShape::default());
        m.mask.picture.as_mut().unwrap().channel = MaskChannel::Alpha;
    }
    e.tick(&show, 0.005);
    let layers = e.layers(out);
    assert_eq!(layers[0].mix.blend, BlendMode::Multiply);
    assert!(layers[0].mix.mask.shape.is_some());
    assert_eq!(
        layers[0].mix.image.version, v,
        "the same file isn't read again"
    );
}

/// The first time a cue is on its display it already has its blend mode
/// and shape mask: never a frame in Normal or unmasked at GO.
#[test]
fn a_cue_is_blended_and_masked_from_its_first_frame() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let id = shape_cue(&mut show);
    {
        let m = show.cue_mut(id).unwrap().kind.media_mut().unwrap();
        m.blend = BlendMode::Difference;
        m.mask.shape = Some(MaskShape::default());
    }
    e.fire(&show, id);
    let t0 = Instant::now();
    while e.layers(out).is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(10), "never up");
        std::thread::sleep(Duration::from_millis(1));
        e.tick(&show, 0.001);
    }
    let layers = e.layers(out);
    assert_eq!(layers[0].mix.blend, BlendMode::Difference);
    assert!(layers[0].mix.mask.shape.is_some());
}

#[test]
fn a_mask_file_that_cant_be_read_is_said_and_shows_nothing_through_it() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let dir = temp("bad");
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("not-a-picture.png");
    std::fs::write(&bad, b"these are words").unwrap();
    let id = shape_cue(&mut show);
    show.cue_mut(id)
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .picture = Some(MaskPicture::file(bad.clone()));
    e.fire(&show, id);
    tick_until(&mut e, &show, "said", |e| {
        e.messages
            .iter()
            .any(|(_, p)| p.contains("mask file") && p.contains("can't be read"))
    });
    assert!(
        e.layers(out)
            .first()
            .is_some_and(|l| !l.mix.image.is_ready())
    );
}

/// A show network's finder: the mask file isn't here until `arrive`.
struct Fake {
    here: AtomicBool,
    generation: AtomicU64,
    copy: PathBuf,
}

impl Finder for Fake {
    fn local(&self, _: &Path) -> Local {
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

#[test]
fn a_mask_file_on_its_way_is_read_only_once_it_is_here_and_from_where_it_is() {
    let mut e = Engine::for_tests();
    let copy = ramp_png(&temp("net"));
    let fake = Arc::new(Fake {
        here: AtomicBool::new(false),
        generation: AtomicU64::new(1),
        copy,
    });
    e.set_media_finder(Some(fake.clone()));
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let id = shape_cue(&mut show);
    // The primary's path, which this computer doesn't have.
    show.cue_mut(id)
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .picture = Some(MaskPicture::file(PathBuf::from("/on/the/primary/ramp.png")));
    e.fire(&show, id);
    tick_until(&mut e, &show, "up", |e| !e.layers(out).is_empty());
    for _ in 0..20 {
        e.tick(&show, 0.005);
    }
    assert!(
        !e.layers(out)[0].mix.image.is_ready(),
        "not read before it is here"
    );
    fake.here.store(true, Ordering::SeqCst);
    fake.generation.fetch_add(1, Ordering::SeqCst);
    tick_until(&mut e, &show, "read once here", |e| {
        e.layers(out)
            .first()
            .is_some_and(|l| l.mix.image.is_ready())
    });
}

#[test]
fn a_track_matte_is_found_on_the_display_and_kept_off_it() {
    let mut e = Engine::for_tests();
    let mut show = Show::default();
    let out = show.outputs[0].id;
    let matte = shape_cue(&mut show);
    let shown = shape_cue(&mut show);
    // On a layer of its own, so neither replaces the other.
    show.cue_mut(matte).unwrap().kind.media_mut().unwrap().layer = 1;
    show.cue_mut(shown)
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .picture = Some(MaskPicture::cue(matte));
    // Before its matte plays: masked by nothing there.
    e.fire(&show, shown);
    tick_until(&mut e, &show, "up", |e| !e.layers(out).is_empty());
    let layers = e.layers(out);
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].matte, None);
    drop(layers);
    e.fire(&show, matte);
    tick_until(&mut e, &show, "both up", |e| e.layers(out).len() == 2);
    let layers = e.layers(out);
    let m = layers.iter().find(|l| l.cue == matte).unwrap();
    let s = layers.iter().find(|l| l.cue == shown).unwrap();
    assert!(m.is_matte && !s.is_matte);
    assert_eq!(s.matte, Some(m.instance));
    // A cue naming itself has no matte, and isn't one.
    drop(layers);
    show.cue_mut(shown)
        .unwrap()
        .kind
        .media_mut()
        .unwrap()
        .mask
        .picture = Some(MaskPicture::cue(shown));
    e.tick(&show, 0.005);
    let layers = e.layers(out);
    assert!(layers.iter().all(|l| !l.is_matte && l.matte.is_none()));
}
