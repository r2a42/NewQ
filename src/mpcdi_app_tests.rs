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
    let frames = mpcdi_frames(&show, &maps, &pics, &HashMap::new());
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
    // The black level is in the alpha map's gamma space (no gammaEmbedded:
    // linear), so as the projector's signal it is beta^(1/2.2).
    let b = (f32::from(beta) / 255.0).powf(1.0 / 2.2);
    for (what, value) in [("white", 255u8), ("black", 0u8)] {
        let tex = layer(&gpu, &[value, value, value, 255].repeat((W * H) as usize));
        let frames = mpcdi_frames(&show, &maps, &pictures_of(id, &tex), &HashMap::new());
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
    assert!(mpcdi_frames(&show, &maps, &HashMap::new(), &HashMap::new()).is_empty());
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

/// What display `id`'s window (`W` × `H`) shows of picture `pic`, by the
/// app's own sums: `display_group` with its own corner pin, mesh and part,
/// and its MPCDI target if `maps` has its map ready; `screen_list` and
/// `screen_blend` for the monitor; `mpcdi_frames`; then as
/// `render::output_loop` draws: the mapped frames, the composite, and the
/// edge blend unless it is off.
fn window_of(
    gpu: &Gpu,
    show: &Show,
    id: OutputId,
    maps: &MpcdiMaps,
    pic: &Arc<LayerTexture>,
) -> Vec<u8> {
    window_with(
        gpu,
        show,
        id,
        maps,
        vec![stretched(pic.clone())],
        (W, H),
        &[],
    )
}

/// The same with the display's `layers` given (on `canvas`: with a part,
/// the whole picture's) and its sub displays' pictures, each drawn in its
/// area of the window as `update_outputs` does (`display_group` with its
/// area, no warp of its own) and handed to `mpcdi_frames` as `pictures`.
fn window_with(
    gpu: &Gpu,
    show: &Show,
    id: OutputId,
    maps: &MpcdiMaps,
    layers: Vec<OutputLayer>,
    canvas: (u32, u32),
    subs: &[(OutputId, crate::stage_live::PictureLayers)],
) -> Vec<u8> {
    let o = show.output(id).unwrap();
    let mesh = o.mesh.clone().filter(|m| m.is_valid()).map(Arc::new);
    let (group, content) = display_group(
        layers,
        canvas,
        (W, H),
        &o.corners,
        mesh,
        show.part_of(id),
        Some(Corners::default()),
        maps.get(&id).map(|(t, ..)| t),
    );
    let mut own = HashMap::new();
    let content: HashMap<OutputId, Vec<OutputLayer>> = content
        .map(|c| {
            own.insert(
                id,
                crate::stage_live::PictureLayers {
                    layers: c.clone(),
                    canvas,
                },
            );
            (id, c)
        })
        .into_iter()
        .collect();
    let mut groups = HashMap::from([(id, group)]);
    let mut pictures = HashMap::new();
    let mut outputs = vec![id];
    for (sub, p) in subs {
        let area = show.output(*sub).unwrap().area;
        let (g, _) = display_group(
            p.layers.clone(),
            p.canvas,
            p.canvas,
            &Corners::default(),
            None,
            None,
            Some(area),
            None,
        );
        groups.insert(*sub, g);
        pictures.insert(*sub, p.clone());
        outputs.push(*sub);
    }
    let list = screen_list(show, &outputs, &groups, &content);
    let blend = screen_blend(show, &outputs, &content);
    let frames: Vec<crate::mapped::MappedFrame> = mpcdi_frames(show, maps, &own, &pictures)
        .into_values()
        .collect();
    let (tex, view) = crate::mapped::gpu_tests::window_target(gpu);
    let pipeline = gpu.compositor.pipeline(&gpu.device, crate::mapped::FORMAT);
    let mut drawer = None;
    let mut cmds = crate::mapped::draw_mapped(
        &mut drawer,
        gpu,
        crate::mapped::MapOwner::Window(5),
        &frames,
    );
    let draw: Vec<_> = list.iter().map(OutputGroup::draw).collect();
    let fade = gpu::BlendPass::new(&gpu.device, crate::mapped::FORMAT);
    let faded = (!blend.is_off()).then(|| {
        fade.set(&gpu.queue, &blend);
        &fade
    });
    cmds.push(gpu.composite(&pipeline, gpu::Slot::Window(5), &view, &draw, faded));
    crate::mapped::gpu_tests::read(gpu, &tex, cmds)
}

static ARRIVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn follower(p: &std::path::Path) -> Found {
    if ARRIVED.load(std::sync::atomic::Ordering::SeqCst) {
        here(p)
    } else {
        Found::Arriving
    }
}

/// A display with its own corner pin, mesh and edge blend draws the same
/// bytes with no MPCDI file, with one still on its way (a follower), and
/// with one turned off after it was ready; ready, it draws the file's warp
/// (a flip) with no blend of its own, and its sub displays aren't drawn
/// again.
#[test]
fn off_or_not_ready_draws_the_displays_own_warp_byte_for_byte_and_ready_draws_the_files() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the MPCDI off test");
        return;
    };
    let dir = scratch("app-own");
    let file = dir.join("flip.mpcdi");
    let r = TestRegion::new("proj1", (W, H), (3, 3), |u, v| [1.0 - u, v, 0.0]);
    write_file(&file, "2d", &[r]);
    let (mut show, id) = show_using(&file);
    show.outputs[0].mpcdi = None;
    show.outputs[0].corners.0[1] = [0.9, 0.1];
    show.outputs[0].blend.right = 0.25;
    let a = picture(60);
    let pic = layer(&gpu, &a);
    let none: MpcdiMaps = HashMap::new();
    let plain = window_of(&gpu, &show, id, &none, &pic);
    // Its blend is drawn (the same without it differs).
    let mut unblended = show.clone();
    unblended.outputs[0].blend.right = 0.0;
    assert!(
        window_of(&gpu, &unblended, id, &none, &pic) != plain,
        "the blend is drawn"
    );
    // With a mesh of its own too.
    show.outputs[0].mesh = Some(crate::mesh::Mesh::from_pin(3, 3, |u, v| {
        [
            u * 0.9 + 0.05,
            v * 0.95 + if u > 0.4 && u < 0.6 { 0.03 } else { 0.0 },
        ]
    }));
    let own = window_of(&gpu, &show, id, &none, &pic);
    assert!(own != plain, "the mesh is drawn");
    // A follower's file on its way: nothing ready, the same bytes.
    show.outputs[0].mpcdi = Some(MpcdiRef::new(file.clone(), "proj1".into()));
    let mut live = MpcdiLive::default();
    live.locate = follower;
    live.watch_every = Duration::ZERO;
    let mut targets = HashMap::new();
    let start = Instant::now();
    while live.status.get(&id) != Some(&Status::Arriving) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            live.status
        );
        std::thread::sleep(Duration::from_millis(5));
        live.look_after(&show, &wants(&show));
    }
    let maps = mpcdi_targets(&gpu, live.maps(&gpu), &mut targets);
    assert!(maps.is_empty());
    assert!(
        window_of(&gpu, &show, id, &maps, &pic) == own,
        "arriving: its own, byte for byte"
    );
    // Come: ready, the file's flip, no blend, no mesh of its own.
    ARRIVED.store(true, std::sync::atomic::Ordering::SeqCst);
    let maps = ready(&gpu, &mut live, &show, id);
    let ready_px = window_of(&gpu, &show, id, &maps, &pic);
    for y in 0..H {
        for x in 0..W {
            near(
                pixel(&ready_px, x, y),
                pixel(&a, W - 1 - x, y),
                1,
                &format!("ready ({x},{y})"),
            );
        }
    }
    // Off: its own again, byte for byte, and nothing of it was changed.
    show.outputs[0].mpcdi.as_mut().unwrap().on = false;
    live.look_after(&show, &wants(&show));
    let maps = mpcdi_targets(&gpu, live.maps(&gpu), &mut targets);
    assert!(
        window_of(&gpu, &show, id, &maps, &pic) == own,
        "off: its own, byte for byte"
    );
    show.outputs[0].mpcdi = None;
    assert!(window_of(&gpu, &show, id, &maps, &pic) == own);
    std::fs::remove_dir_all(&dir).ok();
}

/// A sub display within a display showing its MPCDI picture isn't drawn
/// again on the window (it is in the picture, through the warp); the
/// screen's edge blend is none while it shows it.
#[test]
fn a_sub_display_of_a_display_showing_its_mpcdi_picture_is_not_drawn_again() {
    let mut show = Show::default();
    let id = show.outputs[0].id;
    show.outputs[0].blend.left = 0.1;
    let sub = show.add_display();
    show.outputs
        .iter_mut()
        .find(|o| o.id == sub)
        .unwrap()
        .within = Some(id);
    let groups: HashMap<OutputId, OutputGroup> = [id, sub]
        .into_iter()
        .map(|o| {
            (
                o,
                OutputGroup {
                    layers: Vec::new(),
                    geometry: plain((W, H)),
                },
            )
        })
        .collect();
    let none = HashMap::new();
    assert_eq!(screen_list(&show, &[id, sub], &groups, &none).len(), 2);
    assert_eq!(
        screen_blend(&show, &[id, sub], &none),
        show.outputs[0].blend.clamped()
    );
    let showing = HashMap::from([(id, Vec::new())]);
    assert_eq!(screen_list(&show, &[id, sub], &groups, &showing).len(), 1);
    assert!(screen_blend(&show, &[id, sub], &showing).is_off());
}

/// A display showing part of a wider picture whose source display is
/// switched off (so not in `pictures`), with its own test pattern over the
/// part and a sub display of its own: its window shows the same picture
/// once its MPCDI map is ready as before (the file's warp here is exactly
/// its part, so nothing moves), within 2 steps away from the sub display's
/// edges. Its map's feed is what it drew unwarped (the source's layers, its
/// pattern, its sub display), never the source's sub displays or black.
#[test]
fn a_part_displays_picture_is_the_same_whether_its_map_is_ready_or_not() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter here; skipping the MPCDI part test");
        return;
    };
    let dir = scratch("app-part");
    let file = dir.join("part.mpcdi");
    // Its part, [0.25, 0.5] across the whole picture: the file's places.
    let r = TestRegion::new("L", (W, H), (5, 5), |u, v| [0.25 + 0.5 * u, v, 0.0]);
    write_file(&file, "2d", &[r]);
    let mut show = Show::default();
    let source = show.outputs[0].id;
    let id = show.add_display();
    let sub = show.add_display();
    let other_sub = show.add_display();
    for o in &mut show.outputs {
        if o.id == source {
            o.enabled = false;
            o.picture = Some((2 * W, H));
        } else if o.id == id {
            o.part_of = Some(crate::show::PartOf {
                display: source,
                area: [0.25, 0.0, 0.5, 1.0],
            });
            o.monitor = Some(DisplayRef {
                name: "Left".into(),
                index: 0,
                hardware: None,
            });
            o.mpcdi = Some(MpcdiRef::new(file.clone(), "L".into()));
        } else if o.id == sub {
            o.within = Some(id);
            o.area = Corners::rect(0.5, 0.5, 0.375, 0.375);
        } else if o.id == other_sub {
            // The source's own sub display: not in this display's picture.
            o.within = Some(source);
        }
    }
    assert_eq!(wants(&show)[0].content, crate::mpcdi::Content::Buffer);
    // The source's layers (a picture of ramps, stretched on the whole
    // picture), and its own pattern at half strength over its part.
    let source_layer = stretched(layer(&gpu, &picture(40)));
    let pattern: Vec<u8> = (0..H)
        .flat_map(|y| (0..W).flat_map(move |x| [(y * 6) as u8, 250 - (x * 3) as u8, 120, 255]))
        .collect();
    let mut own_pattern = stretched(layer(&gpu, &pattern));
    own_pattern.opacity = 0.5;
    own_pattern.transform = LayerTransform {
        x: 0.25 + 0.25 - 0.5,
        y: 0.0,
        scale_x: 0.5,
        scale_y: 1.0,
        ..LayerTransform::default()
    };
    let layers = vec![source_layer, own_pattern];
    let flat = |c: [u8; 4]| crate::stage_live::PictureLayers {
        layers: vec![stretched(layer(&gpu, &c.repeat((W * H) as usize)))],
        canvas: (W, H),
    };
    let subs = [
        (sub, flat([10, 200, 30, 255])),
        (other_sub, flat([250, 0, 250, 255])),
    ];
    let canvas = (2 * W, H);
    let none: MpcdiMaps = HashMap::new();
    let before = window_with(&gpu, &show, id, &none, layers.clone(), canvas, &subs[..1]);
    let mut live = MpcdiLive::default();
    live.locate = here;
    live.watch_every = Duration::ZERO;
    let maps = ready(&gpu, &mut live, &show, id);
    // (The other sub display is given as a picture too: it must not show.)
    let after = {
        let o = show.output(id).unwrap();
        let (_, content) = display_group(
            layers.clone(),
            canvas,
            (W, H),
            &o.corners,
            None,
            show.part_of(id),
            Some(Corners::default()),
            maps.get(&id).map(|(t, ..)| t),
        );
        let own = HashMap::from([(
            id,
            crate::stage_live::PictureLayers {
                layers: content.unwrap(),
                canvas,
            },
        )]);
        let pictures: HashMap<_, _> = subs.iter().cloned().collect();
        let frame = mpcdi_frames(&show, &maps, &own, &pictures)
            .remove(&(id, crate::mapped::MapUse::Window))
            .unwrap();
        assert_eq!(frame.map.feeds, vec![source], "the source's output work");
        assert_eq!(frame.feeds[0].groups.len(), 2, "its picture and its sub");
        drawn(&gpu, frame)
    };
    let also = window_with(&gpu, &show, id, &maps, layers, canvas, &subs[..1]);
    assert!(also == after, "window_with draws the same frame");
    // The sub display's edges, in window pixels: (32..56) both ways at H.
    let near_edge = |x: u32, y: u32| {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let edge = |p: f32, lo: f32, hi: f32| (p - lo).abs() < 1.5 || (p - hi).abs() < 1.5;
        let (x0, x1) = (0.5 * W as f32, 0.875 * W as f32);
        let (y0, y1) = (0.5 * H as f32, 0.875 * H as f32);
        (edge(x, x0, x1) && y > y0 - 1.5 && y < y1 + 1.5)
            || (edge(y, y0, y1) && x > x0 - 1.5 && x < x1 + 1.5)
    };
    let mut compared = 0;
    for y in 0..H {
        for x in 0..W {
            if near_edge(x, y) {
                continue;
            }
            compared += 1;
            near(
                pixel(&after, x, y),
                pixel(&before, x, y),
                2,
                &format!("ready against not ready at ({x},{y})"),
            );
        }
    }
    assert!(compared > (W * H * 3 / 4) as usize, "{compared} compared");
    // What was compared isn't black: the source's picture, the pattern over
    // it, and its own sub display (not the source's).
    near(
        pixel(&after, 40, 24),
        [10, 200, 30, 255],
        2,
        "its sub display",
    );
    let p = pixel(&after, 8, 8);
    assert!(p[0] > 20 && p[2] > 20, "the picture and its pattern: {p:?}");
    std::fs::remove_dir_all(&dir).ok();
}
