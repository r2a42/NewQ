use super::*;
use crate::render3d::{Mesh, Paint};
use crate::stage3d::geometry;
use std::sync::Arc;

const HD: f32 = 16.0 / 9.0;

/// A projector `distance` metres in front of the origin (on +Z), looking at
/// it, giving a picture 6 m wide there.
fn six_metres_wide(distance: f32, lumens: f32) -> Projector {
    let mut p = Projector::new(ProjectorId(1), "P".into());
    p.placement.position = [0.0, 0.0, distance];
    p.lens.throw = distance / 6.0;
    p.lumens = lumens;
    p
}

#[test]
fn the_worked_check_ten_thousand_lumens_on_six_metres() {
    // 10,000 lumens over 6 m by 3.375 m (20.25 m²): 494 lux, 157 nits.
    let p = six_metres_wide(9.0, 10_000.0);
    let lux = illuminance(&p, HD, [0.0; 3], Some([0.0, 0.0, 1.0]), Facing::Front);
    assert!((lux - 10_000.0 / 20.25).abs() < 0.05, "{lux}");
    assert!((lux - 493.8).abs() < 0.1, "{lux}");
    let nits = luminance(lux, 1.0);
    assert!((nits - 157.2).abs() < 0.1, "{nits}");
    // Gain 1.5 screen: half as bright again.
    assert!((luminance(lux, 1.5) / nits - 1.5).abs() < 1e-5);
    assert_eq!(luminance(lux, f32::NAN), nits);
    // The same from any throw: it is the picture's size that counts.
    let far = six_metres_wide(30.0, 10_000.0);
    let again = illuminance(&far, HD, [0.0; 3], None, Facing::Front);
    assert!((again - lux).abs() < 0.05, "{again}");
}

#[test]
fn light_falls_off_with_the_square_of_the_distance() {
    let p = six_metres_wide(9.0, 5000.0);
    let near = illuminance(&p, HD, [0.0, 0.0, 4.5], None, Facing::Front);
    let far = illuminance(&p, HD, [0.0; 3], None, Facing::Front);
    assert!((near / far - 4.0).abs() < 1e-3, "{}", near / far);
    // Across a wall square to the lens it is even (the two cosines cancel).
    let n = Some([0.0, 0.0, 1.0]);
    let middle = illuminance(&p, HD, [0.0; 3], n, Facing::Front);
    let corner = illuminance(&p, HD, [2.9, 1.6, 0.0], n, Facing::Front);
    assert!((corner / middle - 1.0).abs() < 1e-3, "{}", corner / middle);
    // Outside the picture, behind the lens: none.
    assert_eq!(illuminance(&p, HD, [3.1, 0.0, 0.0], n, Facing::Front), 0.0);
    assert_eq!(illuminance(&p, HD, [0.0, 0.0, 20.0], n, Facing::Front), 0.0);
}

#[test]
fn a_slanting_wall_gets_the_cosine_and_a_front_screen_nothing_from_behind() {
    let p = six_metres_wide(9.0, 5000.0);
    let square = illuminance(&p, HD, [0.0; 3], Some([0.0, 0.0, 1.0]), Facing::Front);
    for deg in [30.0f32, 60.0, 80.0] {
        let n = [deg.to_radians().sin(), 0.0, deg.to_radians().cos()];
        let e = illuminance(&p, HD, [0.0; 3], Some(n), Facing::Front);
        assert!(
            (e / square - deg.to_radians().cos()).abs() < 1e-3,
            "{deg}: {}",
            e / square
        );
    }
    // Lit from behind: a front screen shows nothing, a rear one (or a wall,
    // whichever way it is wound) the same light.
    let back = Some([0.0, 0.0, -1.0]);
    assert_eq!(illuminance(&p, HD, [0.0; 3], back, Facing::Front), 0.0);
    let rear = illuminance(&p, HD, [0.0; 3], back, Facing::Both);
    assert!((rear - square).abs() < 1e-3);
}

#[test]
fn lumens_from_a_file_are_kept_sane() {
    let mut p = six_metres_wide(9.0, f32::NAN);
    let e = illuminance(&p, HD, [0.0; 3], None, Facing::Front);
    assert!(
        (e - crate::stage3d::projector::DEFAULT_LUMENS / 20.25).abs() < 0.05,
        "{e}"
    );
    p.lumens = 1e12;
    let e = illuminance(&p, HD, [0.0; 3], None, Facing::Front);
    assert!((e - crate::stage3d::projector::MAX_LUMENS / 20.25).abs() < 1.0);
    p.lumens = -3.0;
    assert_eq!(illuminance(&p, HD, [0.0; 3], None, Facing::Front), 0.0);
}

fn wall(z: f32, size: f32) -> Part {
    let mut t = crate::render3d::scene::IDENTITY;
    t[3] = [0.0, 0.0, z, 1.0];
    Part {
        surface: None,
        mesh: Arc::new(geometry::quad(size, size)),
        mesh_key: (z * 1000.0) as u64,
        transform: t,
        paint: Paint::Colour([1.0; 4]),
        lit: true,
        catch: Default::default(),
    }
}

#[test]
fn something_in_the_way_casts_a_shadow() {
    let p = six_metres_wide(9.0, 5000.0);
    let mut q = six_metres_wide(9.0, 5000.0);
    q.id = ProjectorId(2);
    q.placement.position = [1.0, 0.0, 9.0];
    let screen = wall(0.0, 10.0);
    let scene = Scene {
        parts: vec![screen.clone()],
        throws: Vec::new(),
    };
    let ps = [(&p, HD), (&q, HD)];
    let n = Some([0.0, 0.0, 1.0]);
    let lit = lit_by(&ps, &scene, &|_, _| true, [0.0; 3], n, Facing::Front);
    assert_eq!(lit.len(), 2, "both, on the screen itself");
    let both: f32 = lit.iter().map(|(_, l)| l).sum();
    assert!(both > 1.9 * lit[0].1, "light adds");
    // A board in front of the first lens only.
    let mut board = Part {
        mesh: Arc::new(Mesh {
            positions: vec![
                [-0.3, -0.3, 0.0],
                [0.3, -0.3, 0.0],
                [0.3, 0.3, 0.0],
                [-0.3, 0.3, 0.0],
            ],
            normals: vec![],
            uvs: vec![],
            indices: vec![0, 1, 2, 0, 2, 3],
        }),
        ..wall(4.0, 1.0)
    };
    board.mesh_key = 99;
    let scene = Scene {
        parts: vec![screen, board],
        throws: Vec::new(),
    };
    let lit = lit_by(&ps, &scene, &|_, _| true, [0.0; 3], n, Facing::Front);
    assert_eq!(
        lit.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        vec![ProjectorId(2)]
    );
    // The board left out of what blocks (a projector's own body): lit again.
    let lit = lit_by(&ps, &scene, &|i, _| i == 0, [0.0; 3], n, Facing::Front);
    assert_eq!(lit.len(), 2);
    // A hidden projector gives no light.
    let mut hidden = p.clone();
    hidden.visible = false;
    assert!(
        lit_by(
            &[(&hidden, HD)],
            &scene,
            &|i, _| i == 0,
            [0.0; 3],
            n,
            Facing::Front
        )
        .is_empty()
    );
}

/// A projector somewhere odd: turned, tilted, shifted, a 16:10 picture.
fn askew() -> Projector {
    let mut p = Projector::new(ProjectorId(3), "Askew".into());
    p.placement.position = [1.5, 3.0, 8.0];
    p.placement.yaw = 12.0;
    p.placement.pitch = -9.0;
    p.placement.roll = 4.0;
    p.lens.throw = 1.3;
    p.lens.shift = [0.1, 0.35];
    p.lumens = 12_000.0;
    p
}

/// The point `d` metres along the axis in front of the lens through
/// picture point `(u, v)`.
fn along(p: &Projector, u: f32, v: f32, d: f32, aspect: f32) -> [f32; 3] {
    let ray = p.ray(u, v, aspect);
    let one = maths::add(ray.origin, ray.dir);
    let (_, depth_one) = p.in_picture(one, aspect).unwrap();
    maths::add(ray.origin, maths::scale(ray.dir, d / depth_one))
}

#[test]
fn a_throws_matrix_agrees_with_where_the_lens_puts_a_point() {
    let p = askew();
    let aspect = 1.6;
    let t = throw_of(&p, aspect, (1920, 1200), 2, true);
    assert_eq!(t.layer, 2);
    assert!(t.picture && t.on);
    // Points spread over the picture, at several distances.
    for (u, v, d) in [
        (0.5, 0.5, 6.0),
        (0.02, 0.03, 9.0),
        (0.97, 0.1, 3.0),
        (0.2, 0.9, 12.0),
    ] {
        let at = along(&p, u, v, d, aspect);
        let (want, depth) = p.in_picture(at, aspect).unwrap();
        let (got, got_depth) = throw_uv(&t, at).unwrap();
        assert!((got[0] - want[0]).abs() < 1e-4, "u {got:?} {want:?}");
        assert!((got[1] - want[1]).abs() < 1e-4, "v {got:?} {want:?}");
        assert!((got[0] - u).abs() < 1e-4 && (got[1] - v).abs() < 1e-4);
        assert!((got_depth - depth).abs() < 1e-3, "{got_depth} {depth}");
        assert!((got_depth - d).abs() < 1e-3, "{got_depth} {d}");
    }
    // Behind the lens: nowhere.
    let behind = geometry::sub(p.position(), p.axis());
    assert!(throw_uv(&t, behind).is_none());
    // One pixel one metre out.
    let (w1, _) = p.at_one_metre(aspect);
    assert!((t.pixel_at_one_metre - w1 / 1920.0).abs() < 1e-9);
}

#[test]
fn a_throws_light_is_the_same_sum_as_illuminance() {
    let p = askew();
    let aspect = 1.6;
    let t = throw_of(&p, aspect, (1920, 1200), 0, false);
    for (u, v, d, n) in [
        (0.5, 0.5, 6.0, [0.0, 0.0, 1.0]),
        (0.1, 0.2, 9.0, [0.3, 0.1, 0.9]),
        (0.8, 0.7, 4.0, [-0.2, 0.5, 0.8]),
    ] {
        let at = along(&p, u, v, d, aspect);
        let want = illuminance(&p, aspect, at, Some(n), Facing::Both);
        let got = throw_lux(&t, at, n, false);
        assert!(want > 0.0);
        assert!((got / want - 1.0).abs() < 1e-3, "{got} {want}");
        // A front screen takes light on its front only; either side counts
        // both ways.
        let back = [-n[0], -n[1], -n[2]];
        let facing_lens = geometry::dot(n, geometry::sub(p.position(), at)) > 0.0;
        let (front, away) = if facing_lens { (n, back) } else { (back, n) };
        assert!(throw_lux(&t, at, front, true) > 0.0);
        assert_eq!(throw_lux(&t, at, away, true), 0.0);
        assert!((throw_lux(&t, at, away, false) - got).abs() < got * 1e-4);
    }
    // Outside the picture: none. Switched off: none.
    let ray = p.ray(1.2, 0.5, aspect);
    let out = maths::add(ray.origin, maths::scale(ray.dir, 5.0));
    assert_eq!(throw_lux(&t, out, [0.0, 0.0, 1.0], false), 0.0);
    let off = Throw { on: false, ..t };
    let mid = along(&p, 0.5, 0.5, 5.0, aspect);
    assert_eq!(throw_lux(&off, mid, p.axis(), false), 0.0);
}

#[test]
fn the_views_bands_and_colours() {
    assert_eq!(band(10.0, &BRIGHTNESS_STEPS), 0);
    assert_eq!(band(50.0, &BRIGHTNESS_STEPS), 1);
    assert_eq!(band(150.0, &BRIGHTNESS_STEPS), 2);
    assert_eq!(band(399.0, &BRIGHTNESS_STEPS), 3);
    assert_eq!(band(1e6, &BRIGHTNESS_STEPS), 4);
    assert_eq!(band(f32::NAN, &BRIGHTNESS_STEPS), 0);
    assert_eq!(band(3.0, &PIXEL_STEPS_MM), 2);
    assert_eq!(SCALE.len(), BRIGHTNESS_STEPS.len() + 1);
    assert_eq!(SCALE.len(), PIXEL_STEPS_MM.len() + 1);
    assert_eq!(overlap_colour(0), None);
    assert_eq!(overlap_colour(1), Some(OVERLAP[0]));
    assert_eq!(overlap_colour(2), Some(OVERLAP[1]));
    assert_eq!(overlap_colour(7), Some(OVERLAP[2]));
}

#[test]
fn the_white_point_by_itself_is_the_brightest_projector() {
    assert_eq!(auto_white(&[]), 100.0);
    assert_eq!(auto_white(&[f32::NAN, 0.0, -3.0]), 100.0);
    assert_eq!(auto_white(&[120.0, 300.0, 40.0]), 300.0);
    assert_eq!(auto_white(&[0.2]), 1.0);
}

/// The light takes a front screen's side from its normals (`fs_lit`), the
/// sums from its triangles' winding (`pick`'s front): for every shape a
/// screen can have they must agree, or a lit curved screen would go dark
/// where the pointer says it is lit.
#[test]
fn every_screens_normals_point_out_of_its_front() {
    use crate::stage3d::{SurfaceShape, geometry::surface_mesh};
    let shapes = [
        SurfaceShape::Flat {
            width: 4.0,
            height: 2.25,
        },
        SurfaceShape::Curved {
            width: 8.0,
            radius: 5.0,
            height: 3.0,
            convex: false,
        },
        SurfaceShape::Curved {
            width: 8.0,
            radius: 5.0,
            height: 3.0,
            convex: true,
        },
        SurfaceShape::Faceted {
            facets: crate::stage3d::geometry::jumbotron(4, 4.0, 2.0, true, false),
        },
        SurfaceShape::Faceted {
            facets: crate::stage3d::geometry::angled_wall(3, 2, 2.0, 2.0, 20.0),
        },
        SurfaceShape::Faceted {
            facets: crate::stage3d::geometry::angled_wall(3, 1, 2.0, 2.0, -35.0),
        },
    ];
    for shape in shapes {
        for piece in surface_mesh(&shape, crate::stage3d::LoadedModels::none()) {
            let m = &piece.mesh;
            for t in m.indices.chunks(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| m.positions[i as usize]);
                let face = maths::cross(maths::sub(b, a), maths::sub(c, a));
                for i in t {
                    let n = m.normals[*i as usize];
                    assert!(
                        maths::dot(face, n) > 0.0,
                        "{shape:?}: a normal against its triangle's front"
                    );
                }
            }
        }
    }
}
