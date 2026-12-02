//! Model screens as `StageLive` reads them (`stage_live_models`): late,
//! changed on disk, and venue objects taken from the venue.

use super::*;
use crate::stage3d::model::ModelStatus;
use crate::stage3d::{LengthUnit, ModelKey, SurfaceShape, UpAxis};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("newq-stage-models-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const LONG: Duration = Duration::from_secs(10);

/// Passes (looking at the files at once) until `done`, at most `LONG`.
fn passes_until(
    live: &mut StageLive,
    show: &Show,
    shared: &mut StageShared,
    done: impl Fn(&StageLive, &StageShared) -> bool,
) -> Vec<String> {
    let mut words = Vec::new();
    let end = Instant::now() + LONG;
    while !done(live, shared) && Instant::now() < end {
        live.look_now();
        let mut said = Vec::new();
        live.begin(show, shared, &mut said);
        words.extend(said.into_iter().map(|s| match s {
            Said::Note(m) | Said::Problem(m) => m,
        }));
        std::thread::sleep(Duration::from_millis(20));
    }
    words
}

fn model_shape(path: &std::path::Path, object: Option<&str>) -> SurfaceShape {
    SurfaceShape::Model {
        path: path.to_path_buf(),
        object: object.map(String::from),
        units: LengthUnit::Metres,
        up: UpAxis::Y,
        bounds: [[-1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
        triangles: 2,
    }
}

const PANEL: &str = "v -1 0 0\nv 1 0 0\nv 1 1 0\nv -1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n\
                     o Panel\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\n";

fn screen_parts(shared: &StageShared) -> usize {
    shared.scene.parts.iter().filter(|p| !p.lit).count()
}

/// On a show network's computer a model screen's file still on its way:
/// said in words, not drawn, its kind already known (its stored bounds);
/// once it lands it is drawn and the scene made again, once.
#[test]
fn a_model_that_lands_later_is_drawn_once_it_has_come() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static COME: AtomicBool = AtomicBool::new(false);
    fn store(p: &std::path::Path) -> Found {
        if p.extension().is_some_and(|e| e == "obj") && !COME.load(Ordering::SeqCst) {
            Found::Arriving
        } else {
            Found::Here(p.to_path_buf())
        }
    }
    let dir = temp_dir("late");
    let path = dir.join("panel.obj");
    std::fs::write(&path, PANEL).unwrap();
    let mut show = Show::default();
    let id = show.add_surface(Some(model_shape(&path, Some("Panel"))));
    let key = ModelKey::of(&show.stage3d.surface(id).unwrap().shape).unwrap();
    let mut live = StageLive::default();
    live.locate_with(store);
    let mut shared = StageShared::default();
    let mut said = Vec::new();
    for _ in 0..3 {
        live.begin(&show, &mut shared, &mut said);
    }
    assert!(said.is_empty());
    assert_eq!(shared.model_status.get(&key), Some(&ModelStatus::Arriving));
    assert!(ModelStatus::Arriving.words()[0].contains("still arriving"));
    assert_eq!(screen_parts(&shared), 0, "not drawn until it is here");
    assert!(live.wake_at().is_some(), "looked at again");
    let before = shared.scene_key;
    COME.store(true, Ordering::SeqCst);
    std::thread::sleep(ARRIVING_LOOK);
    passes_until(&mut live, &show, &mut shared, |live, shared| {
        screen_parts(shared) == 1 && !live.venue_busy()
    });
    assert_eq!(screen_parts(&shared), 1, "drawn once it has come");
    assert_ne!(shared.scene_key, before, "a new scene");
    assert!(matches!(
        shared.model_status.get(&key),
        Some(ModelStatus::Read(_))
    ));
    assert!(
        shared
            .models
            .get(&show.stage3d.surface(id).unwrap().shape)
            .is_some()
    );
    // And no more: still, the scene stays.
    let landed = shared.scene_key;
    for _ in 0..5 {
        live.begin(&show, &mut shared, &mut Vec::new());
    }
    assert_eq!(shared.scene_key, landed);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A model screen's file written again is read again (two looks agreeing);
/// one whose object is gone says so in words.
#[test]
fn a_model_changed_on_disk_is_read_again() {
    let dir = temp_dir("changed");
    let path = dir.join("panel.obj");
    std::fs::write(&path, PANEL).unwrap();
    let mut show = Show::default();
    let id = show.add_surface(Some(model_shape(&path, Some("Panel"))));
    let shape = show.stage3d.surface(id).unwrap().shape.clone();
    let mut live = StageLive::default();
    let mut shared = StageShared::default();
    passes_until(&mut live, &show, &mut shared, |_, shared| {
        shared.models.get(&shape).is_some()
    });
    let first = shared.models.get(&shape).unwrap().clone();
    assert_eq!(first.pieces[0].mesh.indices.len(), 6);
    let key_before = shared.scene_key;
    // Written again with a third triangle.
    std::fs::write(&path, format!("{PANEL}f 2 3 4\n")).unwrap();
    passes_until(&mut live, &show, &mut shared, |_, shared| {
        shared
            .models
            .get(&shape)
            .is_some_and(|m| m.pieces[0].mesh.indices.len() == 9)
    });
    let second = shared.models.get(&shape).unwrap().clone();
    assert_eq!(second.pieces[0].mesh.indices.len(), 9, "read again");
    assert_ne!(second.key, first.key);
    assert_ne!(shared.scene_key, key_before, "the scene made again");
    // The object renamed in the file: failed, in words.
    std::fs::write(&path, PANEL.replace("o Panel", "o Other")).unwrap();
    let k = ModelKey::of(&shape).unwrap();
    let words = passes_until(&mut live, &show, &mut shared, |_, shared| {
        matches!(shared.model_status.get(&k), Some(ModelStatus::Failed(_)))
    });
    match shared.model_status.get(&k) {
        Some(ModelStatus::Failed(why)) => assert!(why.contains("Panel"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(words.iter().any(|w| w.contains("didn't load")), "{words:?}");
    assert!(shared.models.get(&shape).is_none(), "not drawn");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A venue object made a screen is read again out of the venue, and given
/// back when the screen is deleted.
#[test]
fn a_venue_object_made_a_screen_leaves_the_venue_and_comes_back() {
    let dir = temp_dir("venue-object");
    let path = dir.join("room.obj");
    std::fs::write(
        &path,
        "v -1 0 0\nv 1 0 0\nv 1 1 0\nv -1 1 0\nv -5 0 -5\nv 5 0 -5\nv 5 0 5\n\
         o Wall\nf 1 2 3\nf 1 3 4\no Floor\nf 5 6 7\n",
    )
    .unwrap();
    let mut show = Show::default();
    show.stage3d.venue = Some(Venue::new(path.clone()));
    let mut live = StageLive::default();
    let mut shared = StageShared::default();
    let venue_triangles = |shared: &StageShared| match shared.venue {
        VenueStatus::Loaded { triangles, .. } => Some(triangles),
        _ => None,
    };
    passes_until(&mut live, &show, &mut shared, |live, shared| {
        venue_triangles(shared) == Some(3) && !live.venue_busy()
    });
    assert_eq!(venue_triangles(&shared), Some(3));
    let loaded = shared.venue_model.clone().expect("the venue as read");
    let (shape, placement) =
        crate::ui::stage_edit::venue_object_screen(&show, &loaded, "Wall").unwrap();
    let id = crate::ui::stage_edit::add_model_screen(&mut show, shape, placement, "Wall");
    passes_until(&mut live, &show, &mut shared, |live, shared| {
        venue_triangles(shared) == Some(1) && screen_parts(shared) == 1 && !live.venue_busy()
    });
    assert_eq!(venue_triangles(&shared), Some(1), "the wall left the venue");
    assert_eq!(screen_parts(&shared), 1, "and is a screen");
    show.remove_surface(id);
    passes_until(&mut live, &show, &mut shared, |live, shared| {
        venue_triangles(shared) == Some(3) && !live.venue_busy()
    });
    assert_eq!(venue_triangles(&shared), Some(3), "given back");
    assert_eq!(screen_parts(&shared), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A mapped projector's map, on the card: a model screen whose file comes
/// late is baked into the map once it lands (before, the projector sees
/// nothing of it), and baked once.
#[test]
fn a_model_screen_that_lands_later_is_baked_into_the_map() {
    use crate::mapped::MapUse;
    use std::sync::atomic::{AtomicBool, Ordering};
    static COME: AtomicBool = AtomicBool::new(false);
    fn store(p: &std::path::Path) -> Found {
        if p.extension().is_some_and(|e| e == "obj") && !COME.load(Ordering::SeqCst) {
            Found::Arriving
        } else {
            Found::Here(p.to_path_buf())
        }
    }
    let Some(gpu) = Gpu::headless() else {
        assert!(std::env::var_os("NEWQ_REQUIRE_GPU").is_none(), "no GPU");
        return;
    };
    let dir = temp_dir("bake");
    let path = dir.join("panel.obj");
    std::fs::write(
        &path,
        "v -2 -1.125 0\nv 2 -1.125 0\nv 2 1.125 0\nv -2 1.125 0\n\
         vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\no Panel\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\n",
    )
    .unwrap();
    let (mut show, a, s, p) = crate::stage3d::lensmap::tests::flat_show();
    {
        let sf = show.stage3d.surface_mut(s).unwrap();
        sf.shape = SurfaceShape::Model {
            path: path.clone(),
            object: Some("Panel".into()),
            units: LengthUnit::Metres,
            up: UpAxis::Y,
            bounds: [[-2.0, -1.125, 0.0], [2.0, 1.125, 0.0]],
            triangles: 2,
        };
    }
    show.projector_mut(p).unwrap().mapped = true;
    let mut live = StageLive::default();
    live.locate_with(store);
    let count = crate::stage_render::Counters::for_test();
    live.count_into(count);
    let mut shared = StageShared::default();
    let pictures: HashMap<OutputId, PictureLayers> = show
        .outputs
        .iter()
        .map(|o| {
            (
                o.id,
                PictureLayers {
                    layers: Vec::new(),
                    canvas: (1920, 1080),
                },
            )
        })
        .collect();
    let mut pass = |live: &mut StageLive, shared: &mut StageShared| {
        live.begin(&show, shared, &mut Vec::new());
        let m = live.lens_map(p, (32, 18), MapUse::Window);
        live.send(&gpu, &show, shared, &[], &pictures, &[], &[], true);
        m
    };
    let until = |live: &mut StageLive,
                 shared: &mut StageShared,
                 pass: &mut dyn FnMut(&mut StageLive, &mut StageShared) -> Option<Arc<LensMap>>,
                 done: &dyn Fn(&Option<Arc<LensMap>>) -> bool| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let m = pass(live, shared);
            if done(&m) || Instant::now() > end {
                return m;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    // Still arriving: its kind and feeds are known already (stored
    // bounds), so the map names its canvas; nothing of it is drawn yet.
    let first = until(&mut live, &mut shared, &mut pass, &|m| m.is_some()).expect("a map");
    assert_eq!(
        first.feeds,
        vec![a],
        "the canvas known before the model is here"
    );
    assert_eq!(screen_parts(&shared), 0);
    COME.store(true, Ordering::SeqCst);
    std::thread::sleep(ARRIVING_LOOK);
    let again = until(&mut live, &mut shared, &mut pass, &|m| {
        m.as_ref().is_some_and(|m| m.key != first.key)
    })
    .expect("baked again");
    assert_ne!(again.key, first.key, "baked again with the model");
    assert_eq!(screen_parts(&shared), 1);
    // Still: not baked again.
    let baked = count.0.totals().maps_baked;
    for _ in 0..20 {
        pass(&mut live, &mut shared);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(count.0.totals().maps_baked, baked, "once");
    if let Some(h) = live.forget_device(&mut shared) {
        h.join().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A venue whose every object is made a screen loads as an empty venue (its
/// objects still listed), not a failure that would keep the old venue drawn
/// with the objects in it as well as the screens; given one back, it is
/// read and drawn again.
#[test]
fn a_venue_whose_every_object_is_a_screen_is_read_empty_and_comes_back() {
    let dir = temp_dir("venue-all-taken");
    let path = dir.join("room.obj");
    std::fs::write(
        &path,
        "v -1 0 0\nv 1 0 0\nv 1 1 0\nv -1 1 0\nv -5 0 -5\nv 5 0 -5\nv 5 0 5\n\
         o Wall\nf 1 2 3\nf 1 3 4\no Floor\nf 5 6 7\n",
    )
    .unwrap();
    let mut show = Show::default();
    show.stage3d.venue = Some(Venue::new(path.clone()));
    let mut live = StageLive::default();
    let mut shared = StageShared::default();
    let venue_triangles = |shared: &StageShared| match shared.venue {
        VenueStatus::Loaded { triangles, .. } => Some(triangles),
        _ => None,
    };
    let venue_parts = |shared: &StageShared| shared.scene.parts.iter().filter(|p| p.lit).count();
    passes_until(&mut live, &show, &mut shared, |live, shared| {
        venue_triangles(shared) == Some(3) && !live.venue_busy()
    });
    let loaded = shared.venue_model.clone().expect("the venue as read");
    let mut ids = Vec::new();
    for name in ["Wall", "Floor"] {
        let (shape, placement) =
            crate::ui::stage_edit::venue_object_screen(&show, &loaded, name).unwrap();
        ids.push(crate::ui::stage_edit::add_model_screen(
            &mut show, shape, placement, name,
        ));
    }
    let said = passes_until(&mut live, &show, &mut shared, |live, shared| {
        venue_triangles(shared) == Some(0) && screen_parts(shared) == 2 && !live.venue_busy()
    });
    assert_eq!(venue_triangles(&shared), Some(0), "read, empty: {said:?}");
    assert!(
        !said.iter().any(|s| s.contains("didn't load")),
        "no failure: {said:?}"
    );
    assert_eq!(venue_parts(&shared), 0, "nothing of the venue drawn");
    assert_eq!(screen_parts(&shared), 2, "both are screens");
    let empty = shared.venue_model.clone().expect("the empty venue");
    assert!(empty.parts.is_empty());
    assert_eq!(empty.objects.len(), 2, "its objects still listed");
    // The floor given back: read again, and drawn.
    show.remove_surface(ids[1]);
    passes_until(&mut live, &show, &mut shared, |live, shared| {
        venue_triangles(shared) == Some(1) && !live.venue_busy()
    });
    assert_eq!(venue_triangles(&shared), Some(1), "the floor is back");
    assert!(venue_parts(&shared) > 0);
    assert_eq!(screen_parts(&shared), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A venue load thread gone without an answer (it died) is a failure said
/// once, not a load started again every pass.
#[test]
fn a_venue_load_that_dies_is_a_failure_not_tried_every_pass() {
    let dir = temp_dir("venue-died");
    let path = dir.join("room.obj");
    std::fs::write(&path, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
    let mut show = Show::default();
    show.stage3d.venue = Some(Venue::new(path.clone()));
    let want = (
        show.stage3d.venue.clone().unwrap(),
        show.stage3d.venue_objects_taken(),
    );
    let mut live = StageLive::default();
    let mut shared = StageShared::default();
    let (tx, rx) = std::sync::mpsc::channel();
    drop(tx);
    live.venue.loading = Some((want, rx));
    let mut said = Vec::new();
    live.begin(&show, &mut shared, &mut said);
    assert!(
        matches!(shared.venue, VenueStatus::Failed(_)),
        "{:?}",
        shared.venue
    );
    assert!(live.venue.loading.is_none(), "not started again");
    let problems = |said: &[Said]| {
        said.iter()
            .filter(|s| matches!(s, Said::Problem(m) if m.contains("didn't load")))
            .count()
    };
    assert_eq!(problems(&said), 1);
    let mut again = Vec::new();
    live.begin(&show, &mut shared, &mut again);
    assert!(live.venue.loading.is_none() && !live.venue_busy());
    assert_eq!(problems(&again), 0, "said once");
    assert!(matches!(shared.venue, VenueStatus::Failed(_)));
    let _ = std::fs::remove_dir_all(&dir);
}
