//! End to end (decision 6 of `.claude/notes/model-screens-plan.md`): a show
//! file with two screens made of model files (written here as .glb by
//! `glb::write`, beside the show, named relative to it), one with a
//! picture layout (UVs) and one without whose canvas is laid out from a
//! seat, a mapped projector seeing both and a *Move a screen* cue moving
//! one of them. Saved and opened again by the normal loader, read by
//! `StageLive` as the app reads it (the model files on its thread), its
//! map baked on the card (lavapipe under `WGPU_BACKEND=vulkan`; skipped
//! with no GPU adapter unless `NEWQ_REQUIRE_GPU` is set) and compared with
//! the CPU reference (`lensmap::reference_with`); the moved screen drawn by
//! the live pass over the baked map, at home and where the engine's cue
//! (on the test's own clock) leaves it, against the reference of the
//! screen standing there. Run twice, each screen in turn the one moved, so
//! each is checked baked and live.

use super::map_tests::{map_gpu, map_pass, passes_still};
use super::*;
use crate::mapped::gpu_tests::{H, W, picture};
use crate::mapped::live::{movable_pieces, moving_for};
use crate::mapped::live_tests::{agree, canvas, drawn, standing};
use crate::mapped::{CpuMap, FeedFrame, MapOwner, MappedFrame, unpack_how, unpack_place};
use crate::stage3d::layout::CanvasLayout;
use crate::stage3d::layout::tests::lay_out;
use crate::stage3d::model::ModelStatus;
use crate::stage3d::scene::Mesh;
use crate::stage3d::{Feed, ModelKey, Placement, SurfaceId, WHOLE};

/// Long enough for anything to happen.
const LONG: Duration = Duration::from_secs(30);

/// Where the canvas is laid out from, and where the projector stands: the
/// projector sees exactly the seat's picture.
const SEAT: [f32; 3] = [0.0, 0.0, 10.0];
const FOV: f32 = 30.0;

/// Where the screen with a picture layout stands (unturned, facing the
/// seat), and the one without.
const UV_AT: [f32; 3] = [-2.3, 0.0, 0.0];
const PLAIN_AT: [f32; 3] = [2.3, 0.2, -1.5];

/// A 4 m by 2.25 m panel facing +Z (the seat), its picture layout upright
/// (glTF's v down: (0, 0) its top left) or none (all zero: `glb::write`
/// leaves them out).
fn panel(uvs: bool) -> Mesh {
    let (w, h) = (2.0, 1.125);
    Mesh {
        positions: vec![[-w, -h, 0.0], [w, -h, 0.0], [w, h, 0.0], [-w, h, 0.0]],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        uvs: if uvs {
            vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]
        } else {
            vec![[0.0, 0.0]; 4]
        },
        indices: vec![0, 1, 2, 0, 2, 3],
    }
}

/// Which of the two screens the cue moves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Moved {
    WithUvs,
    LaidOut,
}

struct Made {
    path: std::path::PathBuf,
    /// The picture's display (each its part) and the laid-out canvas.
    uv_canvas: OutputId,
    seat_canvas: OutputId,
    /// The screen with a picture layout and the one without.
    uv: SurfaceId,
    plain: SurfaceId,
    moved: SurfaceId,
    projector: ProjectorId,
}

/// The show, made as the app makes it (the model files read for a new
/// screen by `import_model_file`, added by `add_model_screen`), saved in
/// `dir` with its models in `dir/models`.
fn write_show(dir: &std::path::Path, moved: Moved) -> Made {
    use crate::stage3d::glb::{GlbPart, write};
    use crate::ui::stage_edit::{add_model_screen, import_model_file};
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    let mut show = Show::default();
    let uv_canvas = show.outputs[0].id;
    let seat_canvas = show.add_canvas();
    lay_out(
        &mut show,
        seat_canvas,
        CanvasLayout::FromSeat {
            eye: SEAT,
            target: [0.0, 0.0, 0.0],
            fov_deg: FOV,
        },
    );
    let mut screen = |name: &str, uvs: bool, at: [f32; 3], yaw: f32| {
        let file = models.join(format!("{name}.glb"));
        let mesh = panel(uvs);
        std::fs::write(
            &file,
            write(&[GlbPart {
                name,
                colour: [1.0; 4],
                mesh: &mesh,
            }]),
        )
        .unwrap();
        let (shape, name) = import_model_file(&file).expect("read for a new screen");
        let place = Placement {
            position: at,
            yaw,
            ..Placement::default()
        };
        add_model_screen(&mut show, shape, place, &name)
    };
    let uv = screen("uv", true, UV_AT, 0.0);
    let plain = screen("plain", false, PLAIN_AT, -20.0);
    show.stage3d.surface_mut(uv).unwrap().feed = Feed::Display {
        output: uv_canvas,
        region: WHOLE,
    };
    // Its own part is set aside while its canvas is laid out.
    show.stage3d.surface_mut(plain).unwrap().feed = Feed::Display {
        output: seat_canvas,
        region: [0.1, 0.2, 0.3, 0.3],
    };
    let projector = show.add_projector();
    let pr = show.projector_mut(projector).unwrap();
    pr.placement.position = SEAT;
    pr.lens.aspect = Some(16.0 / 9.0);
    pr.lens.throw = 1.0 / (2.0 * (16.0 / 9.0) * (FOV.to_radians() * 0.5).tan());
    pr.mapped = true;
    let moved = match moved {
        Moved::WithUvs => uv,
        Moved::LaidOut => plain,
    };
    let from = show.stage3d.surface(moved).unwrap().placement;
    let mut c = show.make_cue(crate::show::CueType::Screen, None, 0);
    if let crate::show::CueKind::Screen(sc) = &mut c.kind {
        sc.screen = Some(moved);
        sc.to.x = Some(from.position[0] + 0.5);
        sc.to.y = Some(from.position[1] - 0.3);
        sc.to.z = Some(from.position[2] - 0.8);
        sc.to.yaw = Some(from.yaw + 12.0);
        sc.duration = 1.5;
    }
    show.cues.push(c);
    let path = dir.join("Model screens.newq");
    show.save(&path).unwrap();
    Made {
        path,
        uv_canvas,
        seat_canvas,
        uv,
        plain,
        moved,
        projector,
    }
}

/// The still scene of `show` with its model screens as `models` has them.
fn still_with(show: &Show, models: &crate::stage3d::LoadedModels) -> Scene {
    crate::stage3d::lensmap::still_scene(show, &show.stage3d.scene(show, None, models))
}

/// The moved screen drawn live over `map` (what stands still, baked on the
/// card, with its depth) at `places`, against the reference of it standing
/// there: within 3 steps where the reference's places run on smoothly.
#[allow(clippy::too_many_arguments)]
fn live_against_reference(
    gpu: &Gpu,
    show: &Show,
    live: &StageLive,
    shared: &StageShared,
    made: &Made,
    map: &Arc<LensMap>,
    places: &[(SurfaceId, Placement)],
    what: &str,
) {
    use crate::stage3d::lensmap::{lens_matrix, reference};
    let pr = show.projector(made.projector).unwrap();
    let feeds = map.feeds.clone();
    let canvases: Vec<FeedFrame> = feeds
        .iter()
        .enumerate()
        .map(|(i, o)| canvas(gpu, *o, &picture(40 + 120 * i as u8)))
        .collect();
    let lens = lens_matrix(pr, pr.aspect((W, H)));
    let frame = |map: Arc<LensMap>, moving| MappedFrame {
        target: Arc::new(LayerTexture::new_target(gpu, W, H)),
        map,
        feeds: canvases.clone(),
        moving,
        lens,
        shares: false,
        gamma: 2.2,
        beta: false,
    };
    let baked = reference(
        &still_with(&standing(show, places), &shared.models),
        pr,
        (W, H),
        &feeds,
    );
    let want = drawn(
        gpu,
        &mut None,
        MapOwner::Window(0),
        &frame(Arc::new(LensMap::from_cpu(gpu, &baked, 1)), Vec::new()),
    );
    let pieces = movable_pieces(show, &live.scene, &show.movable_screens());
    assert_eq!(pieces.len(), 1, "{what}: the moved screen's one piece");
    assert!(pieces[0].shows.is_some(), "{what}: showing its canvas");
    let moving = moving_for(show, &pieces, places, &feeds, pr.position());
    let got = drawn(
        gpu,
        &mut None,
        MapOwner::Window(0),
        &frame(map.clone(), moving),
    );
    let a = agree(&baked, &want, &got, 3, what);
    // The moved screen is a good part of what was compared.
    let canvas_of_moved = if made.moved == made.uv {
        made.uv_canvas
    } else {
        made.seat_canvas
    };
    let k = feeds.iter().position(|o| *o == canvas_of_moved).unwrap() as u8;
    let on_moved = (0..(W * H) as usize)
        .filter(|i| unpack_how(baked.how[*i]).feed == Some(k))
        .count();
    assert!(
        on_moved >= 150 && a.compared >= a.fed / 2,
        "{what}: {on_moved} pixels of the moved screen, {} fed, {} compared",
        a.fed,
        a.compared
    );
}

fn end_to_end(moved: Moved) {
    let Some(gpu) = map_gpu() else { return };
    let dir = std::env::temp_dir().join(format!("newq-model-e2e-{moved:?}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let made = write_show(&dir, moved);
    // The file names the models relative to itself.
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&made.path).unwrap()).unwrap();
    let written: Vec<&str> = raw["stage3d"]["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            s["shape"]["Model"]["path"]
                .as_str()
                .expect("a model screen")
        })
        .collect();
    assert_eq!(written.len(), 2);
    for p in &written {
        assert!(std::path::Path::new(p).is_relative(), "{p}");
        assert!(std::path::Path::new(p).starts_with("models"), "{p}");
    }
    // Opened again as the app opens a show.
    let show = Show::load(&made.path).unwrap();
    let keys: Vec<ModelKey> = [made.uv, made.plain]
        .iter()
        .map(|s| ModelKey::of(&show.stage3d.surface(*s).unwrap().shape).unwrap())
        .collect();
    for k in &keys {
        assert!(k.path.starts_with(&dir), "{}", k.path.display());
    }
    let p = made.projector;
    let pr = show.projector(p).unwrap().clone();
    // Both screens' canvases are mapped (each screen reached by the beam:
    // worked out from the stored bounds, read or not).
    let feeds = crate::stage3d::lensmap::feeds_for(&show, p);
    assert!(
        feeds.len() == 2 && feeds.contains(&made.uv_canvas) && feeds.contains(&made.seat_canvas),
        "the projector maps both canvases: {feeds:?}"
    );

    // The app's passes until both models are read and the map baked with
    // them, up to date.
    let mut live = StageLive::default();
    let count = crate::stage_render::Counters::for_test();
    live.count_into(count);
    let mut shared = StageShared::default();
    let asks = [(p, (W, H), MapUse::Window)];
    let end = Instant::now() + LONG;
    loop {
        let maps = map_pass(&mut live, &gpu, &show, &mut shared, &asks);
        let read = keys
            .iter()
            .all(|k| matches!(shared.model_status.get(k), Some(ModelStatus::Read(_))));
        if read && maps[0].is_some() && !live.venue_busy() {
            break;
        }
        assert!(
            Instant::now() < end,
            "read and baked: {:?}",
            shared.model_status
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let maps = passes_still(&mut live, &gpu, &show, &mut shared, &asks);
    let map = maps[0].clone().expect("baked");
    assert!(map.depth.is_some(), "with its depth: a screen moves");
    let still_screen = if made.moved == made.uv {
        made.plain
    } else {
        made.uv
    };
    assert!(
        live.still
            .parts
            .iter()
            .any(|part| part.surface == Some(still_screen)),
        "the still screen's model is in the bake"
    );
    assert!(
        !live
            .still
            .parts
            .iter()
            .any(|part| part.surface == Some(made.moved)),
        "the moved one is left out of it"
    );

    // The card's map against the reference worked out from the same
    // scene of still things.
    let aspect = pr.aspect((W, H));
    let cpu: CpuMap =
        crate::stage3d::lensmap::reference_with(&live.still, &pr, (W, H), aspect, &map.feeds);
    let card = crate::stage3d::model::bake_tests::read_map(&gpu, &map);
    let (compared, shown) = crate::stage3d::model::bake_tests::agree(&card, &cpu);
    assert!(compared > 1000 && shown > 150, "{compared} {shown}");
    // And the reference against the room: what the still screen shows is
    // where its picture is by its own measure.
    let k = |o: OutputId| map.feeds.iter().position(|f| *f == o).unwrap() as u8;
    let mut checked = 0;
    for y in 0..H {
        for x in 0..W {
            let i = (y * W + x) as usize;
            let (feed, place) = (unpack_how(cpu.how[i]).feed, unpack_place(cpu.place[i]));
            let (u, v) = ((x as f32 + 0.5) / W as f32, (y as f32 + 0.5) / H as f32);
            if still_screen == made.uv && feed == Some(k(made.uv_canvas)) {
                // The panel's picture layout, upright: its left edge u 0,
                // its top v 0. Where the pixel's ray meets its plane.
                let ray = pr.ray(u, v, aspect);
                let t = (UV_AT[2] - ray.origin[2]) / ray.dir[2];
                let hit = [
                    ray.origin[0] + t * ray.dir[0] - UV_AT[0],
                    ray.origin[1] + t * ray.dir[1] - UV_AT[1],
                ];
                let want = [(hit[0] + 2.0) / 4.0, (1.125 - hit[1]) / 2.25];
                assert!(
                    (place[0] - want[0]).abs() < 1e-3 && (place[1] - want[1]).abs() < 1e-3,
                    "({x}, {y}) on the screen with a layout: {place:?}, its layout says {want:?}"
                );
                checked += 1;
            }
            if still_screen == made.plain && feed == Some(k(made.seat_canvas)) {
                // Laid out from the seat the projector stands at: its own
                // pixel.
                assert!(
                    (place[0] - u).abs() < 2e-4 && (place[1] - v).abs() < 2e-4,
                    "({x}, {y}) on the laid-out screen: {place:?}, the seat sees {:?}",
                    [u, v]
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 150, "{checked} pixels of the still screen");

    // Live, at home.
    live_against_reference(&gpu, &show, &live, &shared, &made, &map, &[], "at home");

    // GO: the cue plays out on the engine's clock (the test's); nothing is
    // baked again and the map stays.
    let baked = count.0.totals().maps_baked;
    let mut engine = crate::engine::Engine::for_tests();
    engine.fire(&show, show.cues[0].id);
    let mut places = Vec::new();
    for _ in 0..40 {
        engine.tick(&show, 0.1);
        places = engine.moved_screens();
        live.begin(&show, &mut shared, &mut Vec::new());
        let now = live.lens_map(p, (W, H), MapUse::Window);
        assert!(
            now.as_ref().is_some_and(|n| Arc::ptr_eq(n, &map)),
            "the same map"
        );
        live.send(
            &gpu,
            &show,
            &mut shared,
            &[],
            &HashMap::new(),
            &[],
            &places,
            true,
        );
        if !engine.screens_moving() && !places.is_empty() {
            break;
        }
    }
    assert!(!engine.screens_moving(), "the cue has played out");
    let at = places
        .iter()
        .find(|(s, _)| *s == made.moved)
        .map(|(_, at)| *at)
        .expect("the engine moved the screen");
    let home = show.stage3d.surface(made.moved).unwrap().placement;
    assert!(
        (at.position[2] - (home.position[2] - 0.8)).abs() < 1e-4,
        "{at:?}"
    );
    assert!((at.yaw - (home.yaw + 12.0)).abs() < 1e-3, "{at:?}");
    passes_still(&mut live, &gpu, &show, &mut shared, &asks);
    assert_eq!(count.0.totals().maps_baked, baked, "a GO bakes nothing");
    // Live, where the cue left it.
    live_against_reference(&gpu, &show, &live, &shared, &made, &map, &places, "moved");

    if let Some(h) = live.forget_device(&mut shared) {
        h.join().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_show_file_with_model_screens_maps_as_the_reference_the_one_with_a_layout_moved() {
    end_to_end(Moved::WithUvs);
}

#[test]
fn a_show_file_with_model_screens_maps_as_the_reference_the_laid_out_one_moved() {
    end_to_end(Moved::LaidOut);
}
