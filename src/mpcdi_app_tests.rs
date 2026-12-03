//! A display's MPCDI picture as the app makes it (`mpcdi_wants`,
//! `MpcdiLive`, `mpcdi_targets`, `mpcdi_frames`) and draws it on a graphics
//! card (lavapipe in CI: `WGPU_BACKEND=vulkan`; `NEWQ_REQUIRE_GPU=1` makes
//! having none a failure): a known warp moves known pixels, the blend and
//! black level are applied, and off (or not ready) is the display's own.

use super::*;
use crate::mapped::gpu_tests::{H, W, gpu, layer, picture, pixel, plain, shown, stretched, window};
use crate::mpcdi::Grid;
use crate::mpcdi::tests::{TestRegion, scratch, write_file};
use crate::mpcdi_live::{MpcdiLive, Status};
use crate::show::{DisplayRef, MpcdiRef, NodeId};
use crate::stage3d::load::Found;

fn here(p: &std::path::Path) -> Found {
    if p.is_file() {
        Found::Here(p.to_path_buf())
    } else {
        Found::Missing
    }
}

/// A show whose first display has a monitor and uses region `proj1` of
/// `file`.
fn show_using(file: &std::path::Path) -> (Show, OutputId) {
    let mut show = Show::default();
    let id = show.outputs[0].id;
    show.outputs[0].monitor = Some(DisplayRef {
        name: "Left".into(),
        index: 0,
        hardware: None,
    });
    show.outputs[0].mpcdi = Some(MpcdiRef::new(file.to_path_buf(), "proj1".into()));
    (show, id)
}

/// Its window here is `W` × `H`.
fn wants(show: &Show) -> Vec<crate::mpcdi_live::Want> {
    mpcdi_wants(show, NodeId(1), &|_| Some((W, H)))
}

/// The app's passes until the display's map is ready (or a failure, at
/// once).
fn ready(gpu: &Gpu, live: &mut MpcdiLive, show: &Show, id: OutputId) -> MpcdiMaps {
    let mut targets = HashMap::new();
    let start = Instant::now();
    loop {
        let w = wants(show);
        live.look_after(show, &w);
        if let Some(s) = live.status.get(&id).filter(|s| s.is_failure()) {
            panic!("{s:?}");
        }
        let maps = mpcdi_targets(gpu, live.maps(gpu), &mut targets);
        if maps.contains_key(&id) {
            return maps;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "never ready");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The display's own picture, as `update_outputs` puts it in `pictures`.
fn pictures_of(
    id: OutputId,
    tex: &Arc<LayerTexture>,
) -> HashMap<OutputId, crate::stage_live::PictureLayers> {
    HashMap::from([(
        id,
        crate::stage_live::PictureLayers {
            layers: vec![stretched(tex.clone())],
            canvas: (W, H),
        },
    )])
}

/// What its window shows: the frame, and the target as its one layer.
fn drawn(gpu: &Gpu, frame: crate::mapped::MappedFrame) -> Vec<u8> {
    window(gpu, &mut None, 3, &[shown(&frame, plain((W, H)))], &[frame])
}

fn near(got: [u8; 4], want: [u8; 4], steps: i16, what: &str) {
    let ok = (0..3).all(|k| (i16::from(got[k]) - i16::from(want[k])).abs() <= steps);
    assert!(ok && got[3] == 255, "{what}: {got:?}, not {want:?}");
}

/// A file's warp that turns the picture left to right and moves it up a
/// quarter (9 rows): pixel (x, y) shows the picture's (W-1-x, y+9), and
/// the bottom quarter, past the picture, is black.
#[test]
fn a_known_warp_moves_known_pixels_and_shows_nothing_past_the_picture() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the MPCDI warp test");
        return;
    };
    let dir = scratch("app-warp");
    let file = dir.join("warp.mpcdi");
    let r = TestRegion::new("proj1", (W, H), (5, 5), |u, v| [1.0 - u, v + 0.25, 0.0]);
    write_file(&file, "2d", &[r]);
    let (show, id) = show_using(&file);
    let mut live = MpcdiLive::default();
    live.locate = here;
    live.watch_every = Duration::ZERO;
    let maps = ready(&gpu, &mut live, &show, id);
    assert!(matches!(
        live.status[&id],
        Status::Read {
            blend: false,
            black: false,
            ..
        }
    ));
    let a = picture(90);
    let pics = pictures_of(id, &layer(&gpu, &a));
    let frames = mpcdi_frames(&show, &maps, &pics);
    let frame = frames[&(id, crate::mapped::MapUse::Window)].clone();
    assert_eq!(frame.map.feeds, vec![id], "its own picture is its feed");
    assert!(!frame.beta && !frame.shares);
    let out = drawn(&gpu, frame);
    for y in 0..H {
        for x in 0..W {
            let want = if y + 9 < H {
                pixel(&a, W - 1 - x, y + 9)
            } else {
                [0, 0, 0, 255]
            };
            near(pixel(&out, x, y), want, 1, &format!("({x},{y})"));
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The file's blend (a ramp across, stored in linear light) is turned into
/// the projector's signal through the display's gamma, and its black level
/// lifts the floor: white shows `b + (1 - b) * alpha^(1/2.2)`, black shows
/// `b`, within 2 steps.
#[test]
fn the_files_blend_and_black_level_are_applied() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the MPCDI blend test");
        return;
    };
    let dir = scratch("app-blend");
    let file = dir.join("blend.mpcdi");
    let mut r = TestRegion::new("proj1", (W, H), (3, 3), |u, v| [u, v, 0.0]);
    let ramp: Vec<u8> = (0..H)
        .flat_map(|_| (0..W).map(|x| (x * 255 / (W - 1)) as u8))
        .collect();
    r.alpha = Some((
        Grid {
            size: (W, H),
            data: ramp.clone(),
        },
        None,
    ));
    let beta = 26u8;
    r.beta = Some(Grid {
        size: (W, H),
        data: vec![beta; (W * H) as usize],
    });
    write_file(&file, "2d", &[r]);
    let (show, id) = show_using(&file);
    let mut live = MpcdiLive::default();
    live.locate = here;
    live.watch_every = Duration::ZERO;
    let maps = ready(&gpu, &mut live, &show, id);
    assert!(matches!(
        live.status[&id],
        Status::Read {
            blend: true,
            black: true,
            ..
        }
    ));
    let b = f32::from(beta) / 255.0;
    for (what, value) in [("white", 255u8), ("black", 0u8)] {
        let tex = layer(&gpu, &[value, value, value, 255].repeat((W * H) as usize));
        let frames = mpcdi_frames(&show, &maps, &pictures_of(id, &tex));
        let frame = frames[&(id, crate::mapped::MapUse::Window)].clone();
        assert!(frame.beta);
        let out = drawn(&gpu, frame);
        for y in [0, H / 2, H - 1] {
            for x in 0..W {
                let alpha = f32::from(ramp[(y * W + x) as usize]) / 255.0;
                let signal = f32::from(value) / 255.0 * alpha.powf(1.0 / 2.2);
                let v = ((b + (1.0 - b) * signal) * 255.0).round() as u8;
                near(
                    pixel(&out, x, y),
                    [v, v, v, 255],
                    2,
                    &format!("{what} ({x},{y})"),
                );
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Off (or removed, or a display that is a mapped projector's or has no
/// window here) wants no map, keeps none and makes no frame: the display's
/// setup has no MPCDI picture, so `update_outputs` draws it by the code
/// that drew it before (its own corner pin, mesh and blend). On again, it
/// is baked again.
#[test]
fn off_wants_no_map_and_makes_no_frame_so_the_display_is_its_own() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the MPCDI off test");
        return;
    };
    let dir = scratch("app-off");
    let file = dir.join("off.mpcdi");
    let r = TestRegion::new("proj1", (W, H), (3, 3), |u, v| [u, v, 0.0]);
    write_file(&file, "2d", &[r]);
    let (mut show, id) = show_using(&file);
    // Its own warp, which must come back as it was.
    show.outputs[0].corners.0[0] = [0.1, 0.05];
    show.outputs[0].blend.right = 0.2;
    let own = show.outputs[0].clone();
    let mut live = MpcdiLive::default();
    live.locate = here;
    live.watch_every = Duration::ZERO;
    let mut targets = HashMap::new();
    ready(&gpu, &mut live, &show, id);
    show.outputs[0].mpcdi.as_mut().unwrap().on = false;
    assert!(wants(&show).is_empty());
    live.look_after(&show, &wants(&show));
    let maps = mpcdi_targets(&gpu, live.maps(&gpu), &mut targets);
    assert!(maps.is_empty() && targets.is_empty());
    assert!(mpcdi_frames(&show, &maps, &HashMap::new()).is_empty());
    // Nothing of the display's own was changed by it.
    let mut back = show.outputs[0].clone();
    back.mpcdi = own.mpcdi.clone();
    assert_eq!(
        serde_json::to_string(&back).unwrap(),
        serde_json::to_string(&own).unwrap()
    );
    // Removed: the same.
    show.outputs[0].mpcdi = None;
    assert!(wants(&show).is_empty());
    // No window here, a computer of its own, no monitor: none wanted.
    show.outputs[0].mpcdi = own.mpcdi.clone();
    assert_eq!(wants(&show).len(), 1);
    assert!(mpcdi_wants(&show, NodeId(1), &|_| None).is_empty());
    show.outputs[0].computer = Some(NodeId(2));
    assert!(wants(&show).is_empty());
    show.outputs[0].computer = None;
    show.outputs[0].monitor = None;
    assert!(wants(&show).is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

/// A display showing part of a wider picture reads the file's places in
/// that picture (`Content::Buffer`): its feed is the whole picture.
#[test]
fn a_display_showing_part_of_a_picture_maps_from_the_whole_picture() {
    let mut show = Show::default();
    let (picture, left, _right) = show.add_blended_pair(1920, 1080, 0.1);
    let o = show.outputs.iter_mut().find(|o| o.id == left).unwrap();
    o.monitor = Some(DisplayRef {
        name: "Left".into(),
        index: 0,
        hardware: None,
    });
    o.mpcdi = Some(MpcdiRef::new("/cal/wall.mpcdi".into(), "L".into()));
    let w = mpcdi_wants(&show, NodeId(1), &|_| Some((W, H)));
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].feed, picture);
    assert_eq!(w[0].content, crate::mpcdi::Content::Buffer);
}
