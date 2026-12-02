//! Screens made of a model, pure: bounds, checks, pieces, corners.

use super::*;
use crate::show::Show;
use crate::stage3d::load::{Found, ModelObject, read_model_file};
use crate::stage3d::{LoadedModels, Placement, Stage3d, Surface, SurfaceId, Venue};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4)
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "newq-model-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn here(p: &Path) -> Found {
    Found::Here(p.to_path_buf())
}

/// An OBJ in centimetres, Z up: a 200 x 100 quad standing in X and Z, with
/// a picture layout, and a second object with none.
const OBJ: &str = "v -100 0 0\nv 100 0 0\nv 100 0 100\nv -100 0 100\nv 0 50 0\nv 10 50 0\nv 0 50 10\n\
     vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n\
     o Panel\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\n\
     o Prop\nf 5 6 7\n";

fn key(path: &Path, object: Option<&str>) -> ModelKey {
    ModelKey {
        path: path.to_path_buf(),
        object: object.map(String::from),
        units: LengthUnit::Centimetres,
        up: UpAxis::Z,
    }
}

#[test]
fn the_stored_bounds_are_the_box_of_the_pieces_as_read() {
    let d = temp_dir("bounds");
    let path = d.join("panel.obj");
    std::fs::write(&path, OBJ).unwrap();
    let file = read_model_file(&path, &here).unwrap();
    let info = file.object(Some("Panel")).unwrap();
    let shape = crate::ui::stage_edit::model_shape(
        path.clone(),
        Some("Panel".into()),
        &info,
        LengthUnit::Centimetres,
        UpAxis::Z,
    )
    .unwrap();
    let SurfaceShape::Model {
        bounds, triangles, ..
    } = &shape
    else {
        panic!("a model shape");
    };
    assert_eq!(*triangles, 2, "triangles written at import");
    // 2 m wide, 1 m high (Z up made Y up), in metres.
    assert!(close3(bounds[0], [-1.0, 0.0, 0.0]), "{bounds:?}");
    assert!(close3(bounds[1], [1.0, 1.0, 0.0]), "{bounds:?}");
    let (model, checks) = loaded_model(&file, &key(&path, Some("Panel")), "panel.obj").unwrap();
    assert_eq!(checks.uvs, UvLayout::Fine);
    assert!(model.pieces.iter().all(|p| p.wrap), "a model's pieces wrap");
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for piece in &model.pieces {
        for p in &piece.mesh.positions {
            let q = geometry::point(&piece.transform, *p);
            for k in 0..3 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
    }
    assert!(close3(lo, bounds[0]) && close3(hi, bounds[1]));
    // Through `surface_mesh` once read, nothing before.
    let mut models = LoadedModels::default();
    assert!(geometry::surface_mesh(&shape, &models).is_empty());
    models
        .read
        .insert(key(&path, Some("Panel")), Arc::new(model.clone()));
    assert_eq!(geometry::surface_mesh(&shape, &models).len(), 1);
    // The box `boxes` and the projectors use is the stored one.
    assert_eq!(
        crate::stage3d::projector::surface_box(&shape),
        Some((bounds[0], bounds[1]))
    );
    // Units changed on the row: the bounds follow.
    let again = rebound(
        *bounds,
        (LengthUnit::Centimetres, UpAxis::Z),
        (LengthUnit::Millimetres, UpAxis::Y),
    );
    assert!(close3(again[0], [-0.1, 0.0, 0.0]), "{again:?}");
    assert!(close3(again[1], [0.1, 0.0, 0.1]), "{again:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn bounds_from_a_file_are_never_trusted() {
    let nan = f32::NAN;
    assert!(sane_bounds(&[[0.0; 3]; 2]).is_none(), "unwritten");
    assert!(
        sane_bounds(&[[1.0, 0.0, 0.0], [0.0, 1.0, 1.0]]).is_none(),
        "inverted"
    );
    assert!(sane_bounds(&[[nan, 0.0, 0.0], [1.0; 3]]).is_none());
    assert!(sane_bounds(&[[0.0; 3], [f32::INFINITY, 1.0, 1.0]]).is_none());
    assert!(sane_bounds(&[[0.0; 3], [1e9, 1.0, 1.0]]).is_none());
    assert!(sane_bounds(&[[-1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]).is_some());
    let bad = SurfaceShape::Model {
        path: "x.obj".into(),
        object: None,
        units: LengthUnit::Metres,
        up: UpAxis::Y,
        bounds: [[1.0, nan, 0.0], [0.0, 1.0, 1.0]],
        triangles: 3,
    };
    assert!(stored_box(&bad).is_none());
    assert!(crate::stage3d::projector::surface_box(&bad).is_none());
    // Rebounding them leaves them as they are.
    let b = [[1.0, nan, 0.0], [0.0, 1.0, 1.0]];
    let r = rebound(
        b,
        (LengthUnit::Metres, UpAxis::Y),
        (LengthUnit::Feet, UpAxis::Z),
    );
    assert!(r[0][1].is_nan());
}

#[test]
fn a_model_with_no_or_overlapping_picture_layout_says_so() {
    let d = temp_dir("uvs");
    let path = d.join("panel.obj");
    std::fs::write(&path, OBJ).unwrap();
    let file = read_model_file(&path, &here).unwrap();
    let (_, prop) = loaded_model(&file, &key(&path, Some("Prop")), "panel.obj").unwrap();
    assert_eq!(prop.uvs, UvLayout::None);
    assert!(prop.words().iter().any(|w| w == NO_UVS_WORDS));
    // The whole file: one object without UVs makes it so.
    let (_, all) = loaded_model(&file, &key(&path, None), "panel.obj").unwrap();
    assert_eq!(all.uvs, UvLayout::None);
    let missing = loaded_model(&file, &key(&path, Some("Gone")), "panel.obj").unwrap_err();
    assert!(missing.contains("no object called \"Gone\""), "{missing}");

    // Two quads over the same UVs overlap; side by side they don't; the
    // same moved a whole picture across (wrapped) still does.
    let quad = |x: f32, u: f32| {
        let mut m = geometry::quad(1.0, 1.0);
        for p in &mut m.positions {
            p[0] += x;
        }
        for t in &mut m.uvs {
            t[0] = t[0] * 0.5 + u;
        }
        m
    };
    let join = |a: Mesh, b: Mesh| {
        let mut m = a.clone();
        let base = m.positions.len() as u32;
        m.positions.extend(b.positions);
        m.normals.extend(b.normals);
        m.uvs.extend(b.uvs);
        m.indices.extend(b.indices.iter().map(|i| i + base));
        m
    };
    assert!(!uv_overlaps(&quad(0.0, 0.0)), "one quad");
    assert!(
        !uv_overlaps(&join(quad(0.0, 0.0), quad(2.0, 0.5))),
        "side by side"
    );
    assert!(uv_overlaps(&join(quad(0.0, 0.0), quad(2.0, 0.0))), "on top");
    assert!(
        uv_overlaps(&join(quad(0.0, 0.0), quad(2.0, 1.0))),
        "wrapped on top"
    );
    // A model's split along a shared edge (a quad's two triangles) never
    // counts.
    let mut grid = Mesh::default();
    for i in 0..4 {
        let mut q = geometry::quad(1.0, 1.0);
        for t in &mut q.uvs {
            t[0] = t[0] * 0.25 + i as f32 * 0.25;
        }
        grid = join(grid, q);
    }
    assert!(!uv_overlaps(&grid), "neighbours sharing edges");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_model_past_the_screen_limit_is_cut_and_says_so() {
    let mut file = crate::stage3d::load::ModelFile::default();
    let n = MAX_SCREEN_TRIANGLES + 10;
    let mesh = Mesh {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        indices: [0, 1, 2].repeat(n),
    };
    file.meshes.insert("Big".into(), mesh);
    file.objects.push(ModelObject {
        name: "Big".into(),
        triangles: n,
        bounds: Some(crate::stage3d::load::Bounds {
            min: [0.0; 3],
            max: [1.0, 1.0, 0.0],
        }),
        uvs: true,
    });
    let k = ModelKey {
        path: "big.glb".into(),
        object: Some("Big".into()),
        units: LengthUnit::Metres,
        up: UpAxis::Y,
    };
    let (m, checks) = loaded_model(&file, &k, "big.glb").unwrap();
    let drawn: usize = m.pieces.iter().map(|p| p.mesh.indices.len() / 3).sum();
    assert_eq!(drawn, MAX_SCREEN_TRIANGLES);
    assert_eq!(checks.left_out, 10);
    assert!(checks.words().iter().any(|w| w.contains("only the first")));
}

#[test]
fn a_model_screens_corners_are_its_mesh_corners_once_and_capped() {
    // A grid of 100 x 100 quads: 10,201 corners shared between them.
    let mut mesh = Mesh::default();
    let n = 100u32;
    for y in 0..=n {
        for x in 0..=n {
            mesh.positions.push([x as f32 * 0.01, y as f32 * 0.01, 0.0]);
            mesh.normals.push([0.0, 0.0, 1.0]);
            mesh.uvs.push([0.0, 0.0]);
        }
    }
    for y in 0..n {
        for x in 0..n {
            let i = y * (n + 1) + x;
            mesh.indices
                .extend([i, i + 1, i + n + 2, i, i + n + 2, i + n + 1]);
        }
    }
    let model = LoadedModel {
        pieces: vec![
            geometry::Piece {
                mesh: std::sync::Arc::new(mesh.clone()),
                key: None,
                transform: crate::stage3d::scene::IDENTITY,
                region: WHOLE,
                wrap: true,
            },
            // The same corners again: each once.
            geometry::Piece {
                mesh: std::sync::Arc::new(mesh),
                key: None,
                transform: crate::stage3d::scene::IDENTITY,
                region: WHOLE,
                wrap: true,
            },
        ],
        key: 1,
    };
    let c = corners_of(&model);
    assert!(
        c.len() <= MAX_CORNERS && c.len() > MAX_CORNERS / 2,
        "{}",
        c.len()
    );
    assert_eq!(*corners_kept(&model), c);
    // A small one: every corner, once.
    let small = LoadedModel {
        pieces: vec![geometry::Piece {
            mesh: std::sync::Arc::new(geometry::quad(1.0, 1.0)),
            key: None,
            transform: crate::stage3d::scene::IDENTITY,
            region: WHOLE,
            wrap: true,
        }],
        key: 2,
    };
    assert_eq!(corners_of(&small).len(), 4);
}

/// A show with a venue file and a screen made of its object "Wall".
fn venue_show() -> (Show, SurfaceId) {
    let mut show = Show::default();
    show.stage3d.venue = Some(Venue::new("/v/room.glb".into()));
    let id = show.add_surface(Some(SurfaceShape::Model {
        path: "/v/room.glb".into(),
        object: Some("Wall".into()),
        units: LengthUnit::Metres,
        up: UpAxis::Y,
        bounds: [[-2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
        triangles: 2,
    }));
    (show, id)
}

#[test]
fn a_venue_object_made_a_screen_is_taken_from_the_venue_until_it_is_deleted() {
    let (mut show, id) = venue_show();
    let taken = show.stage3d.venue_objects_taken();
    assert!(taken.contains("Wall"));
    // Shown off: still the screen's.
    show.stage3d.surface_mut(id).unwrap().visible = false;
    assert!(show.stage3d.venue_objects_taken().contains("Wall"));
    // A screen of the whole file takes nothing.
    show.add_surface(Some(SurfaceShape::Model {
        path: "/v/room.glb".into(),
        object: None,
        units: LengthUnit::Metres,
        up: UpAxis::Y,
        bounds: [[-2.0, 0.0, 0.0], [2.0, 3.0, 0.0]],
        triangles: 2,
    }));
    assert_eq!(show.stage3d.venue_objects_taken().len(), 1);
    // A sample venue has no objects to take.
    let mut sample = show.clone();
    sample.stage3d.venue = Some(Venue::sample(
        crate::stage3d::samples::SampleVenue::BlackBox,
    ));
    assert!(sample.stage3d.venue_objects_taken().is_empty());
    // Deleted: given back.
    show.remove_surface(id);
    assert!(show.stage3d.venue_objects_taken().is_empty());
}

#[test]
fn kinds_and_mapped_feeds_are_the_same_read_or_not() {
    use crate::stage3d::projector::Projector;
    let (mut show, id) = venue_show();
    let canvas = show.add_display();
    show.stage3d.surface_mut(id).unwrap().feed = crate::stage3d::Feed::Display {
        output: canvas,
        region: WHOLE,
    };
    // A projector 6 m in front of the wall, looking at it.
    let p = show.add_projector();
    let display = show.add_display();
    {
        let pr = show.projector_mut(p).unwrap();
        pr.placement = Placement {
            position: [0.0, 1.5, 6.0],
            ..Placement::default()
        };
        pr.display = Some(display);
        pr.mapped = true;
    }
    let _: &Projector = show.projector(p).unwrap();
    let s: Surface = show.stage3d.surface(id).unwrap().clone();
    let kind = show.kind_of(&s);
    let feeds = show.mapped_feeds(p);
    assert_eq!(
        kind,
        crate::stage3d::ScreenKind::Front,
        "the projector reaches it"
    );
    assert_eq!(feeds.used, vec![canvas]);
    // Neither reads the mesh: the same with the model read (here a mesh
    // that is somewhere else entirely) as without.
    let mut models = LoadedModels::default();
    let mut far = geometry::quad(1.0, 1.0);
    for p in &mut far.positions {
        p[0] += 1000.0;
    }
    models.read.insert(
        ModelKey::of(&s.shape).unwrap(),
        Arc::new(LoadedModel {
            pieces: vec![geometry::Piece {
                mesh: std::sync::Arc::new(far),
                key: None,
                transform: crate::stage3d::scene::IDENTITY,
                region: WHOLE,
                wrap: true,
            }],
            key: 9,
        }),
    );
    let scene_with = show.stage3d.scene(&show, None, &models);
    let scene_without = show.stage3d.scene(&show, None, LoadedModels::none());
    assert!(
        scene_with.parts.len() > scene_without.parts.len(),
        "drawn once read"
    );
    assert_eq!(show.kind_of(&s), kind);
    assert_eq!(show.mapped_feeds(p).used, feeds.used);
    assert_eq!(show.mapped_feeds(p).screens, feeds.screens);
    let _: &Stage3d = &show.stage3d;
}

#[test]
fn a_click_on_the_venue_finds_the_object_under_it() {
    let d = temp_dir("pick");
    let path = d.join("room.obj");
    std::fs::write(
        &path,
        "v -1 0 0\nv 1 0 0\nv 1 1 0\nv -1 1 0\nv 3 0 -1\nv 5 0 -1\nv 5 1 -1\n\
         o Wall\nf 1 2 3\nf 1 3 4\no Side\nf 5 6 7\n",
    )
    .unwrap();
    let venue = Venue::new(path.clone());
    let loaded = crate::stage3d::load::load_venue(&path, &venue).unwrap();
    let stage = Stage3d {
        venue: Some(venue),
        ..Stage3d::default()
    };
    let scene = stage.scene(&Show::default(), Some(&loaded), LoadedModels::none());
    let at = |x: f32| venue_object_at(&scene, &loaded, [x, 0.5, 5.0], [0.0, 0.0, -1.0]);
    assert_eq!(at(0.0).as_deref(), Some("Wall"));
    assert_eq!(at(4.5).as_deref(), Some("Side"));
    assert_eq!(at(-10.0), None);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_model_shape_round_trips_and_an_older_newq_keeps_it_as_unknown() {
    let shape = SurfaceShape::Model {
        path: "screens/wall.glb".into(),
        object: Some("Wall".into()),
        units: LengthUnit::Centimetres,
        up: UpAxis::Z,
        bounds: [[-1.0, 0.0, 0.0], [1.0, 2.0, 0.5]],
        triangles: 12,
    };
    let json = serde_json::to_string(&shape).unwrap();
    let back: SurfaceShape = serde_json::from_str(&json).unwrap();
    assert_eq!(back, shape);
    // Defaults unwritten: no object, metres, Y up, no bounds, no triangles.
    let bare = SurfaceShape::Model {
        path: "wall.obj".into(),
        object: None,
        units: LengthUnit::Metres,
        up: UpAxis::Y,
        bounds: [[0.0; 3]; 2],
        triangles: 0,
    };
    let json = serde_json::to_string(&bare).unwrap();
    assert_eq!(json, r#"{"Model":{"path":"wall.obj"}}"#);
    // A later NewQ's unit or axis reads leniently.
    let odd: SurfaceShape =
        serde_json::from_str(r#"{"Model":{"path":"w.obj","units":"Furlongs","up":"W"}}"#).unwrap();
    assert!(matches!(
        odd,
        SurfaceShape::Model {
            units: LengthUnit::Metres,
            up: UpAxis::Y,
            ..
        }
    ));
    // An older NewQ, which knows no Model, keeps such a shape as written,
    // as this one keeps a later NewQ's shape.
    let later: SurfaceShape =
        serde_json::from_str(r#"{"Hologram":{"path":"h.glb","depth":3}}"#).unwrap();
    assert!(matches!(later, SurfaceShape::Unknown(_)));
    assert_eq!(
        serde_json::to_value(&later).unwrap(),
        serde_json::json!({"Hologram": {"path": "h.glb", "depth": 3}})
    );
}

#[test]
fn a_model_screens_file_is_kept_relative_and_travels() {
    let d = temp_dir("relative");
    let show_path = d.join("show.newq");
    let model = d.join("models").join("wall.obj");
    let mut show = Show::default();
    show.add_surface(Some(SurfaceShape::Model {
        path: model.clone(),
        object: None,
        units: LengthUnit::Metres,
        up: UpAxis::Y,
        bounds: [[-1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
        triangles: 2,
    }));
    show.save(&show_path).unwrap();
    let text = std::fs::read_to_string(&show_path).unwrap();
    assert!(text.contains("\"path\": \"models"), "{text}");
    assert!(!text.contains(&d.display().to_string()), "{text}");
    let back = Show::load(&show_path).unwrap();
    assert_eq!(
        back.stage3d.surfaces[0].shape,
        show.stage3d.surfaces[0].shape
    );
    // Its file goes with the show's media to the other computers.
    assert_eq!(crate::net::store::manifest::media_paths(&back), vec![model]);
    let _ = std::fs::remove_dir_all(&d);
}

/// The picture layout check stops once an overlap is certain, and tries no
/// more than `UV_CHECK_CELLS` cells, saying "not checked" past it: a model
/// of 200,000 triangles each over the whole picture is read at once, never
/// 200,000 times the whole grid.
#[test]
fn the_picture_layout_check_stops_when_decided_and_never_runs_on() {
    // `quads` quads, each mapped to the whole picture.
    let quads = |n: usize| {
        let mut m = Mesh::default();
        for i in 0..n {
            let base = m.positions.len() as u32;
            let x = i as f32;
            m.positions.extend([
                [x, 0.0, 0.0],
                [x, 1.0, 0.0],
                [x + 1.0, 1.0, 0.0],
                [x + 1.0, 0.0, 0.0],
            ]);
            m.normals.extend([[0.0, 0.0, 1.0]; 4]);
            m.uvs
                .extend([[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]);
            m.indices
                .extend([0, 1, 2, 0, 2, 3].iter().map(|k| base + k));
        }
        m
    };
    let many = quads(MAX_SCREEN_TRIANGLES / 2);
    let c = uv_check(&many, UV_CHECK_CELLS);
    assert_eq!(c.overlaps, Some(true), "{c:?}");
    // Decided within the first few triangles' worth of the grid.
    let grid = 128 * 128;
    assert!(c.cells_tried <= 4 * grid, "{c:?}");
    // Thin slivers across the picture: each tries a whole grid's worth of
    // cells and covers none, so it is never decided. Past the cap, not
    // checked (and no more cells tried than the cap).
    let mut slivers = Mesh::default();
    for i in 0..MAX_SCREEN_TRIANGLES as u32 {
        let x = i as f32;
        slivers
            .positions
            .extend([[x, 0.0, 0.0], [x + 1.0, 1.0, 0.0], [x + 1.0, 1.001, 0.0]]);
        slivers.normals.extend([[0.0, 0.0, 1.0]; 3]);
        slivers
            .uvs
            .extend([[0.0, 0.0], [0.999, 0.999], [0.999, 0.9999]]);
        slivers.indices.extend([3 * i, 3 * i + 1, 3 * i + 2]);
    }
    let c = uv_check(&slivers, UV_CHECK_CELLS);
    assert_eq!(c.overlaps, None, "{c:?}");
    assert!(c.cells_tried <= UV_CHECK_CELLS, "{c:?}");
    assert!(c.cells_tried > UV_CHECK_CELLS / 2, "it did try: {c:?}");
    let checks = ModelChecks {
        triangles: 1,
        left_out: 0,
        uvs: UvLayout::NotChecked,
        warnings: Vec::new(),
        size: None,
    };
    assert_eq!(checks.words(), [NOT_CHECKED_WORDS]);
}

/// A model screen's pieces are shared, never copied: a scene made of it
/// holds the very meshes read, with the keys worked out as read, and the
/// pieces are counted without being made (`piece_count`, asked per
/// projector row per frame).
#[test]
fn a_model_screens_pieces_are_shared_not_copied() {
    let d = temp_dir("shared");
    let path = d.join("panel.obj");
    std::fs::write(&path, OBJ).unwrap();
    let file = read_model_file(&path, &here).unwrap();
    let k = key(&path, Some("Panel"));
    let (model, _) = loaded_model(&file, &k, "panel.obj").unwrap();
    assert!(
        model
            .pieces
            .iter()
            .all(|p| p.key == Some(p.mesh.content_key()))
    );
    let model = Arc::new(model);
    let mut models = LoadedModels::default();
    models.read.insert(k, model.clone());
    let mut show = Show::default();
    let shape = SurfaceShape::Model {
        path: path.clone(),
        object: Some("Panel".into()),
        units: LengthUnit::Centimetres,
        up: UpAxis::Z,
        bounds: [[-1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
        triangles: 2,
    };
    show.add_surface(Some(shape.clone()));
    let pieces = geometry::surface_mesh(&shape, &models);
    assert!(Arc::ptr_eq(&pieces[0].mesh, &model.pieces[0].mesh));
    let scene = show.stage3d.scene(&show, None, &models);
    let part = scene
        .parts
        .iter()
        .find(|p| p.surface.is_some())
        .expect("the screen drawn");
    assert!(
        Arc::ptr_eq(&part.mesh, &model.pieces[0].mesh),
        "the mesh read, not a copy"
    );
    assert_eq!(Some(part.mesh_key), model.pieces[0].key);
    // Counted without being made, the same as made, for every shape.
    let shapes = [
        shape,
        SurfaceShape::default(),
        SurfaceShape::Curved {
            width: 4.0,
            radius: 3.0,
            height: 2.0,
            convex: false,
        },
        SurfaceShape::Faceted {
            facets: vec![
                crate::stage3d::Facet {
                    width: 1.0,
                    height: 1.0,
                    placement: Placement::default(),
                    uv: WHOLE,
                };
                3
            ],
        },
        SurfaceShape::Unknown(serde_json::json!({ "Later": {} })),
    ];
    for s in &shapes {
        for m in [&models, LoadedModels::none()] {
            assert_eq!(
                geometry::piece_count(s, m),
                geometry::surface_mesh(s, m).len(),
                "{s:?}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A model screen's stored box and triangles are what import wrote: when its
/// file is read and they are the same (a whole file, and a venue object),
/// nothing is to be written; when the file was exported again larger, or
/// the stored ones are missing or can't be used, the file's as read are.
/// Written once (`bring_sizes_up_to_date`), they agree.
#[test]
fn a_model_files_changed_size_is_found_and_an_unchanged_one_is_not() {
    let d = temp_dir("size");
    let path = d.join("panel.obj");
    std::fs::write(&path, OBJ).unwrap();
    let read = |object: Option<&str>, shape: &SurfaceShape| {
        let file = read_model_file(&path, &here).unwrap();
        let k = ModelKey::of(shape).unwrap();
        let name = object.unwrap_or("all");
        loaded_model(&file, &k, name).unwrap().1
    };
    // A whole file, made a screen.
    let file = read_model_file(&path, &here).unwrap();
    let whole = crate::ui::stage_edit::model_shape(
        path.clone(),
        None,
        &file.object(None).unwrap(),
        LengthUnit::Centimetres,
        UpAxis::Z,
    )
    .unwrap();
    assert_eq!(size_changed(&whole, &read(None, &whole)), None, "unchanged");
    // A venue object, made a screen from the venue as read.
    let mut venue = Venue::new(path.clone());
    venue.units = LengthUnit::Centimetres;
    venue.up = UpAxis::Z;
    let loaded = load::load_venue(&path, &venue).unwrap();
    let mut show = Show::default();
    show.stage3d.venue = Some(venue);
    let (object, _) = crate::ui::stage_edit::venue_object_screen(&show, &loaded, "Panel").unwrap();
    let checks = read(Some("Panel"), &object);
    assert_eq!(size_changed(&object, &checks), None, "unchanged");
    // Exported again twice as big, with one more triangle.
    std::fs::write(
        &path,
        "v -200 0 0\nv 200 0 0\nv 200 0 200\nv -200 0 200\nv 0 0 300\n\
         vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n\
         o Panel\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\nf 3 4 5\n",
    )
    .unwrap();
    let checks = read(Some("Panel"), &object);
    let (now, tris) = size_changed(&object, &checks).expect("changed");
    assert!(
        close3(now[0], [-2.0, 0.0, 0.0]) && close3(now[1], [2.0, 3.0, 0.0]),
        "{now:?}"
    );
    assert_eq!(tris, 3);
    // Written into the show: then the same.
    let id = show.add_surface(Some(object.clone()));
    let mut status = std::collections::BTreeMap::new();
    status.insert(
        ModelKey::of(&object).unwrap(),
        ModelStatus::Read(checks.clone()),
    );
    assert!(bring_sizes_up_to_date(&mut show.stage3d, &status));
    let written = show.stage3d.surface(id).unwrap().shape.clone();
    let SurfaceShape::Model {
        bounds, triangles, ..
    } = &written
    else {
        panic!("a model");
    };
    assert_eq!((*bounds, *triangles), (now, 3));
    assert_eq!(size_changed(&written, &checks), None);
    assert!(!bring_sizes_up_to_date(&mut show.stage3d, &status), "once");
    // Missing (an older import) or unusable stored bounds: written.
    for bad in [
        [[0.0; 3]; 2],
        [[1.0, 0.0, 0.0], [-1.0, 1.0, 0.0]],
        [[0.0; 3], [1e9; 3]],
    ] {
        let mut shape = written.clone();
        if let SurfaceShape::Model { bounds, .. } = &mut shape {
            *bounds = bad;
        }
        assert_eq!(size_changed(&shape, &checks), Some((now, 3)), "{bad:?}");
    }
    // Another shape, or nothing read with a box: nothing.
    assert_eq!(size_changed(&SurfaceShape::default(), &checks), None);
    let no_box = ModelChecks {
        size: None,
        ..checks
    };
    assert_eq!(size_changed(&whole, &no_box), None);
    let _ = std::fs::remove_dir_all(&d);
}
