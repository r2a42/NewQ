//! The bake drawn for real and read back, against the CPU reference
//! (`stage3d::lensmap::reference`). Skipped where there is no GPU adapter
//! (`NEWQ_REQUIRE_GPU` makes that a failure); under Xvfb or headless,
//! `WGPU_BACKEND=vulkan` with lavapipe.

use super::*;
use crate::mapped::{CpuMap, unpack_how, unpack_place};
use crate::render3d::{Options, Target};
use crate::show::Show;
use crate::stage3d::lensmap::tests::{box_part, flat_show, still_of};
use crate::stage3d::lensmap::{feeds_for, map_key, reference_with, still_key};
use crate::stage3d::{Facet, Feed, Placement, ProjectorId, SurfaceShape, geometry};

/// How far a GPU place may be from the reference's, away from edges: a
/// share of the feed's picture (the packing's own step is 1/65535)...
const PLACE_WITHIN: f32 = 3e-5;
/// ...and a share of one projector pixel's step in the feed's picture
/// there. (The bake averages four samples a quarter of a pixel off the
/// middle; where a curved or faceted screen bends within the pixel, the
/// average is a little off the middle's place, by a share of a pixel
/// whatever the map's size.)
const PIXEL_WITHIN: f32 = 0.02;

fn test_gpu() -> Option<Gpu> {
    let gpu = Gpu::headless();
    if gpu.is_none() && std::env::var_os("NEWQ_REQUIRE_GPU").is_some() {
        panic!("NEWQ_REQUIRE_GPU is set but there is no GPU adapter");
    }
    if gpu.is_none() {
        eprintln!("no GPU adapter here; skipping the lens map bake test");
    }
    gpu
}

/// A texture's pixels, rows packed.
fn read(gpu: &Gpu, tex: &wgpu::Texture) -> Vec<[u8; 4]> {
    let (w, h) = (tex.width(), tex.height());
    let row = (w * 4).next_multiple_of(256);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("lens map readback"),
        size: u64::from(row * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        tex.size(),
    );
    gpu.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let data = slice.get_mapped_range().expect("mapped");
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let start = (y * row) as usize;
        for x in 0..w as usize {
            let i = start + x * 4;
            out.push([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        }
    }
    out
}

/// The map read back from the card.
fn read_map(gpu: &Gpu, map: &LensMap) -> CpuMap {
    CpuMap {
        size: map.size,
        place: read(gpu, &map.place),
        how: read(gpu, &map.how),
        depth: None,
        depth_range: map.depth_range,
        feeds: map.feeds.clone(),
    }
}

const SIZE: (u32, u32) = (64, 36);

/// Bake projector `p`'s map of `scene` and its reference, at `SIZE`.
fn both(
    gpu: &Gpu,
    renderer: &mut Renderer,
    show: &Show,
    scene: &Scene,
    p: ProjectorId,
) -> (CpuMap, CpuMap) {
    let pr = show.projector(p).expect("there");
    let aspect = pr.aspect(SIZE);
    let feeds = feeds_for(show, p);
    let key = map_key(still_key(scene), pr, aspect, SIZE, false, &feeds);
    let baked = renderer
        .bake(
            gpu,
            &Bake {
                scene,
                projector: pr,
                aspect,
                size: SIZE,
                key,
                feeds: &feeds,
                depth: false,
            },
        )
        .expect("baked");
    assert_eq!(baked.key, key);
    assert_eq!(baked.size, SIZE);
    (
        read_map(gpu, &baked),
        reference_with(scene, pr, SIZE, aspect, &feeds),
    )
}

/// What the card's map and the reference agree on, pixel for pixel away
/// from the edges of what the reference sees: (pixels compared, of them
/// showing a feed). Fails at the first one off.
fn agree(gpu_map: &CpuMap, cpu: &CpuMap) -> (usize, usize) {
    agree_where(gpu_map, cpu, &|_, _| true)
}

/// `agree`, only at the pixels `apart` says yes to (and away from its
/// noes): where one screen meets another a picture laid out from a seat
/// jumps when seen from anywhere else, as it should.
fn agree_where(gpu_map: &CpuMap, cpu: &CpuMap, apart: &dyn Fn(u32, u32) -> bool) -> (usize, usize) {
    assert_eq!(gpu_map.feeds, cpu.feeds, "the same canvases, in order");
    let (w, h) = cpu.size;
    let feed = |m: &CpuMap, x: u32, y: u32| unpack_how(m.how[(y * w + x) as usize]).feed;
    let mut compared = 0;
    let mut shown = 0;
    let mut worst = 0.0f32;
    for y in 0..h {
        for x in 0..w {
            let want = feed(cpu, x, y);
            // An edge: a neighbour that sees something else (or none, at the
            // picture's own edge).
            let edge = x == 0
                || y == 0
                || x + 1 == w
                || y + 1 == h
                || (y - 1..y + 2)
                    .flat_map(|ny| (x - 1..x + 2).map(move |nx| (nx, ny)))
                    .any(|(nx, ny)| feed(cpu, nx, ny) != want || !apart(nx, ny));
            if edge {
                continue;
            }
            let i = (y * w + x) as usize;
            let got = unpack_how(gpu_map.how[i]);
            assert_eq!(got.feed, want, "the feed at ({x}, {y})");
            compared += 1;
            if want.is_some() {
                shown += 1;
                assert_eq!(got.coverage, 1.0, "covered at ({x}, {y})");
                assert_eq!(got.share, 1.0);
                let place =
                    |m: &CpuMap, x: u32, y: u32| unpack_place(m.place[(y * w + x) as usize]);
                let (a, b) = (place(gpu_map, x, y), place(cpu, x, y));
                // One pixel's step in the feed's picture here.
                let step = [place(cpu, x + 1, y), place(cpu, x, y + 1)]
                    .iter()
                    .map(|n| (n[0] - b[0]).abs().max((n[1] - b[1]).abs()))
                    .fold(0.0f32, f32::max);
                let off = (a[0] - b[0]).abs().max((a[1] - b[1]).abs());
                worst = worst.max(off / step.max(1e-9));
                assert!(
                    off <= PLACE_WITHIN + PIXEL_WITHIN * step,
                    "the place at ({x}, {y}): {a:?} on the card, {b:?} worked out"
                );
            }
        }
    }
    eprintln!(
        "compared {compared} pixels, {shown} showing a feed; worst place off by {worst} of a pixel"
    );
    (compared, shown)
}

/// Most of the picture compared, and some of it showing a feed.
fn enough(got: (usize, usize), shown_at_least: usize) {
    let all = (SIZE.0 * SIZE.1) as usize;
    assert!(got.0 > all / 2, "only {} of {all} compared", got.0);
    assert!(got.1 >= shown_at_least, "only {} showed a feed", got.1);
}

#[test]
fn a_flat_screen_bakes_as_the_reference_works_it_out() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    // Filled, then from further off and to one side (the screen inside the
    // picture: its edges are inside it).
    let (mut show, _, _, p) = flat_show();
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    enough(agree(&g, &c), 2000);
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [0.8, 0.5, pr.placement.position[2] * 1.7];
    pr.placement.yaw = 6.0;
    pr.placement.roll = 3.0;
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    enough(agree(&g, &c), 500);
}

#[test]
fn a_curved_screen_bakes_as_the_reference_works_it_out() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (mut show, _, s, p) = flat_show();
    for convex in [false, true] {
        show.stage3d.surface_mut(s).unwrap().shape = SurfaceShape::Curved {
            width: 5.0,
            radius: 3.0,
            height: 2.0,
            convex,
        };
        let pr = show.projector_mut(p).unwrap();
        pr.placement.position = [0.3, 0.2, 5.0];
        let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
        enough(agree(&g, &c), 500);
    }
}

#[test]
fn a_faceted_screen_bakes_as_the_reference_works_it_out() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (mut show, _, s, p) = flat_show();
    // A wall of three panels bent towards the audience, each its share of
    // the picture; and a box of screens seen from a corner.
    let walls: [Vec<Facet>; 2] = [
        geometry::angled_wall(3, 1, 1.5, 2.0, 25.0),
        geometry::jumbotron(4, 2.0, 1.5, false, true),
    ];
    for facets in walls {
        show.stage3d.surface_mut(s).unwrap().shape = SurfaceShape::Faceted { facets };
        let pr = show.projector_mut(p).unwrap();
        pr.placement = Placement {
            position: [1.0, 0.5, 6.0],
            yaw: 8.0,
            pitch: -4.0,
            ..Placement::default()
        };
        let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
        enough(agree(&g, &c), 300);
    }
}

#[test]
fn a_box_in_the_way_is_baked_as_a_hole_and_a_screen_on_a_wall_wins() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (show, _, _, p) = flat_show();
    let mut scene = still_of(&show);
    scene
        .parts
        .insert(0, box_part([0.3, -0.2, 0.6], [0.6, 0.4, 0.3]));
    let (g, c) = both(&gpu, &mut r, &show, &scene, p);
    enough(agree(&g, &c), 1000);
    // The box's shadow is there: the middle is black on the card too.
    let i = (18 * SIZE.0 + 36) as usize;
    assert_eq!(unpack_how(g.how[i]).feed, None);
    // A wall flush behind the screen: the screen everywhere, no fighting.
    let mut scene = still_of(&show);
    scene
        .parts
        .insert(0, box_part([0.0, 0.0, -0.5], [6.0, 6.0, 0.5]));
    let (g, c) = both(&gpu, &mut r, &show, &scene, p);
    enough(agree(&g, &c), 2000);
    assert!(
        g.how.iter().all(|h| unpack_how(*h).feed == Some(0)),
        "every pixel the screen"
    );
}

#[test]
fn front_and_rear_screens_bake_from_either_side_as_the_reference_says() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (mut show, _, s, p) = flat_show();
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [0.2, 0.1, -pr.placement.position[2] * 1.3];
    pr.placement.yaw = 180.0;
    // A front screen from behind: nothing at all.
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    assert!(g.how.iter().all(|h| unpack_how(*h).feed.is_none()));
    agree(&g, &c);
    // A rear screen: its picture, mirrored, as worked out.
    show.stage3d.surface_mut(s).unwrap().rear = true;
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    enough(agree(&g, &c), 1000);
}

#[test]
fn two_canvases_bake_as_two_feeds_in_the_scenes_order() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (mut show, a, s, p) = flat_show();
    let b = show.add_display();
    show.stage3d.surface_mut(s).unwrap().placement.position = [-1.0, 0.0, 0.0];
    let right = show.add_surface(Some(SurfaceShape::Flat {
        width: 2.0,
        height: 2.0,
    }));
    let sr = show.stage3d.surface_mut(right).unwrap();
    sr.placement.position = [1.2, 0.0, 0.3];
    sr.feed = Feed::Display {
        output: b,
        region: [0.0, 0.0, 1.0, 1.0],
    };
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    assert_eq!(g.feeds, vec![a, b]);
    enough(agree(&g, &c), 1500);
    let feeds: std::collections::HashSet<_> =
        g.how.iter().filter_map(|h| unpack_how(*h).feed).collect();
    assert_eq!(feeds.len(), 2);
}

#[test]
fn a_map_baked_in_tiles_is_the_map_baked_whole() {
    let Some(gpu) = test_gpu() else { return };
    let (mut show, _, _, p) = flat_show();
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [0.4, 0.3, pr.placement.position[2] * 1.4];
    pr.placement.roll = 10.0;
    let scene = still_of(&show);
    let mut r = Renderer::new(&gpu);
    // Tiles that don't divide the picture: edge tiles are smaller.
    r.bake_in_tiles(10);
    let (g, c) = both(&gpu, &mut r, &show, &scene, p);
    enough(agree(&g, &c), 800);
}

#[test]
fn a_card_that_refuses_the_bake_refuses_it_and_still_draws_the_stage() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    r.refuse_bake();
    let (show, _, _, p) = flat_show();
    let scene = still_of(&show);
    let pr = show.projector(p).unwrap();
    let job = Bake {
        scene: &scene,
        projector: pr,
        aspect: pr.aspect(SIZE),
        size: SIZE,
        key: 1,
        feeds: &[],
        depth: false,
    };
    assert!(r.bake(&gpu, &job).is_err());
    assert!(r.bake_refused());
    assert!(r.bake(&gpu, &job).is_err(), "and never tried again");
    // The stage is still drawn.
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 32,
            height: 18,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    let stats = r.render(
        &gpu,
        &Target {
            view: &view,
            format: wgpu::TextureFormat::Rgba8Unorm,
            size: (32, 18),
            owner: 1,
        },
        &scene,
        &pr.camera(pr.aspect(SIZE)),
        &|_| None,
        &Options::default(),
    );
    assert_eq!(stats.parts, 1);
}

/// The bake's shader as DirectX 12's HLSL and a Mac's MSL, written by naga
/// as wgpu does there (as `lit.rs`'s test does for the light's).
#[test]
fn the_bake_shader_is_written_for_directx_and_metal() {
    let src = source();
    let module = naga::front::wgsl::parse_str(&src).expect("the bake's shader reads");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&module)
    .expect("the bake's shader is valid");
    for model in [
        naga::back::hlsl::ShaderModel::V5_1,
        naga::back::hlsl::ShaderModel::V6_0,
    ] {
        let options = naga::back::hlsl::Options {
            shader_model: model,
            ..Default::default()
        };
        let mut hlsl = String::new();
        naga::back::hlsl::Writer::new(&mut hlsl, &options, &Default::default())
            .write(&module, &info, None)
            .expect("written as HLSL");
        assert!(hlsl.contains("fs_bake") && hlsl.contains("fs_resolve"));
        assert!(hlsl.contains("fs_bake_depth") && hlsl.contains("fs_resolve_depth"));
    }
    let (msl, _) =
        naga::back::msl::write_string(&module, &info, &Default::default(), &Default::default())
            .expect("written as MSL");
    assert!(msl.contains("fs_bake") && msl.contains("fs_resolve"));
    assert!(msl.contains("fs_bake_depth") && msl.contains("fs_resolve_depth"));
}

#[test]
fn the_bakes_numbers_are_packed_as_its_shader_reads_them() {
    assert_eq!(size_of::<BakeFrame>(), 96);
    assert_eq!(size_of::<BakePart>(), 208);
    assert_eq!(size_of::<TileUniform>(), 16);
}

/// Bake `p`'s map of `scene` with its depth, and the reference's.
fn both_with_depth(
    gpu: &Gpu,
    renderer: &mut Renderer,
    show: &Show,
    scene: &Scene,
    p: ProjectorId,
) -> (CpuMap, CpuMap) {
    let pr = show.projector(p).expect("there");
    let aspect = pr.aspect(SIZE);
    let feeds = feeds_for(show, p);
    let key = map_key(still_key(scene), pr, aspect, SIZE, true, &feeds);
    let baked = renderer
        .bake(
            gpu,
            &Bake {
                scene,
                projector: pr,
                aspect,
                size: SIZE,
                key,
                feeds: &feeds,
                depth: true,
            },
        )
        .expect("baked");
    assert_eq!(baked.depth_range, crate::stage3d::lensmap::DEPTH_RANGE);
    let mut got = read_map(gpu, &baked);
    got.depth = Some(read(gpu, baked.depth.as_ref().expect("a depth picture")));
    (
        got,
        crate::stage3d::lensmap::reference_with_depth(scene, pr, SIZE, aspect, &feeds),
    )
}

/// The card's depth against the reference's, away from where the depth
/// jumps (an edge of something): within half the step to a neighbour (the
/// card's is the nearest of four samples a quarter of a pixel off the
/// middle) and a millimetre. How many compared.
fn depth_agrees(g: &CpuMap, c: &CpuMap) -> usize {
    use crate::mapped::unpack_depth;
    let range = crate::stage3d::lensmap::DEPTH_RANGE;
    let (w, h) = c.size;
    let d = |m: &CpuMap, x: u32, y: u32| {
        unpack_depth(m.depth.as_ref().unwrap()[(y * w + x) as usize], range)
    };
    let mut compared = 0;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let here = d(c, x, y);
            let step = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
                .iter()
                .map(|(nx, ny)| (d(c, *nx, *ny) - here).abs())
                .fold(0.0f32, f32::max);
            // An edge: a jump of more than a few centimetres to a neighbour.
            if step > 0.05 || here >= range.1 * 0.999 {
                continue;
            }
            let got = d(g, x, y);
            assert!(
                (got - here).abs() <= 0.5 * step + 1e-3,
                "the depth at ({x}, {y}): {got} on the card, {here} worked out"
            );
            compared += 1;
        }
    }
    compared
}

#[test]
fn a_maps_depth_bakes_as_the_reference_works_it_out() {
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (mut show, _, _, m, p) = crate::stage3d::lensmap::tests::movable_show();
    // From off to one side, so the depth changes across the picture.
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [0.8, 0.5, pr.placement.position[2] * 1.4];
    pr.placement.yaw = 7.0;
    let still = still_of(&show);
    // The movable screen isn't in it: the map is as if it weren't there.
    let (g, c) = both_with_depth(&gpu, &mut r, &show, &still, p);
    enough(agree(&g, &c), 500);
    assert!(depth_agrees(&g, &c) > 600);
    // Where nothing stands, the card's depth is the far end exactly, as
    // the reference's (a moving screen there is never hidden).
    let nothing = [255, 255, 255, 255];
    let far: Vec<usize> = (0..c.depth.as_ref().unwrap().len())
        .filter(|i| c.depth.as_ref().unwrap()[*i] == nothing)
        .collect();
    assert!(far.len() > 100, "the screen doesn't fill the picture");
    let gd = g.depth.as_ref().unwrap();
    let agreeing = far.iter().filter(|i| gd[**i] == nothing).count();
    // (Bar a pixel at the screen's edge, where a sample may meet it.)
    assert!(
        agreeing * 10 >= far.len() * 9,
        "{agreeing} of {}",
        far.len()
    );
    assert!(gd.iter().all(|px| *px == nothing || px[3] == 255));
    // A box of the room in front: its front is the depth there.
    let mut scene = still.clone();
    scene
        .parts
        .insert(0, box_part([0.3, -0.2, 0.6], [0.6, 0.4, 0.3]));
    let (g, c) = both_with_depth(&gpu, &mut r, &show, &scene, p);
    enough(agree(&g, &c), 300);
    assert!(depth_agrees(&g, &c) > 600);
    // The place and feed are those the plain bake makes.
    let (plain, _) = both(&gpu, &mut r, &show, &scene, p);
    assert_eq!(plain.place, g.place);
    assert_eq!(plain.how, g.how);
    let _ = m;
}

// ----- A canvas laid out from a seat (0.29) ---------------------------------------

/// A canvas laid out from a seat across three screens at different depths:
/// baked from the seat itself (each pixel's place is that pixel, across the
/// screens' meeting edges too), from elsewhere, and thrown straight across,
/// each as the reference works it out.
#[test]
fn a_canvas_laid_out_from_a_seat_bakes_as_the_reference_works_it_out() {
    use crate::stage3d::layout::CanvasLayout;
    use crate::stage3d::layout::tests::{SEAT_EYE, SEAT_TARGET, lay_out, screens_seen, seat_show};
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (mut show, canvas, _, p) = seat_show();
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    enough(agree(&g, &c), 400);
    // From the seat, the card's places are the pixels' own middles.
    let (w, h) = SIZE;
    let mut worst = 0.0f32;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let how = unpack_how(g.how[i]);
            if how.feed.is_none() || how.coverage < 1.0 {
                continue;
            }
            let at = unpack_place(g.place[i]);
            let want = [(x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32];
            worst = worst.max((at[0] - want[0]).abs().max((at[1] - want[1]).abs()));
        }
    }
    eprintln!("from the seat, worst place off the pixel's middle: {worst}");
    assert!(worst < 2e-4, "{worst}");
    // From somewhere else (away from where one screen meets another, where
    // the picture jumps from anywhere but the seat).
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [2.5, 3.0, 8.0];
    pr.placement.yaw = 12.0;
    pr.placement.pitch = -8.0;
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    let seen = screens_seen(&still_of(&show), show.projector(p).unwrap(), SIZE);
    let one_screen = |x: u32, y: u32| {
        let here = seen[(y * SIZE.0 + x) as usize];
        (y.saturating_sub(1)..(y + 2).min(SIZE.1)).all(|ny| {
            (x.saturating_sub(1)..(x + 2).min(SIZE.0))
                .all(|nx| seen[(ny * SIZE.0 + nx) as usize] == here)
        })
    };
    enough(agree_where(&g, &c, &one_screen), 300);
    // Straight across.
    lay_out(
        &mut show,
        canvas,
        CanvasLayout::Across {
            eye: SEAT_EYE,
            target: SEAT_TARGET,
            width: 7.0,
        },
    );
    let (g, c) = both(&gpu, &mut r, &show, &still_of(&show), p);
    enough(agree_where(&g, &c, &one_screen), 300);
}

/// Each screen its part (the default) bakes byte for byte what 0.28's bake
/// shader baked.
#[test]
fn each_screen_its_part_bakes_exactly_as_before() {
    use crate::stage3d::layout::CanvasLayout;
    use crate::stage3d::layout::tests::{lay_out, seat_show};
    let Some(gpu) = test_gpu() else { return };
    let (mut show, canvas, _, p) = seat_show();
    lay_out(&mut show, canvas, CanvasLayout::EachItsPart);
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [1.0, 2.0, 9.0];
    pr.placement.yaw = 5.0;
    let scene = still_of(&show);
    let mut now = Renderer::new(&gpu);
    let (g, _) = both(&gpu, &mut now, &show, &scene, p);
    let mut before = Renderer::new(&gpu);
    before.bake_source = format!(
        "{}{}",
        crate::mapped::WGSL_UNPACK,
        include_str!("before_0_29/bake.wgsl")
    );
    let (b, _) = both(&gpu, &mut before, &show, &scene, p);
    let shown = g
        .how
        .iter()
        .filter(|h| unpack_how(**h).feed.is_some())
        .count();
    assert!(shown > 300, "{shown}");
    assert!(g.place == b.place && g.how == b.how, "the same bytes");
}

/// A model's picture layout (UVs past 0..1, `wrap`) bakes wrapped, as the
/// reference works it out, away from where the wrap's seam crosses.
#[test]
fn a_models_uvs_past_the_picture_bake_wrapped() {
    use crate::render3d::{CanvasFrom, Paint};
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (show, a, _, p) = flat_show();
    let mut scene = still_of(&show);
    let screen = scene
        .parts
        .iter_mut()
        .find(|q| matches!(q.paint, Paint::Output { .. }))
        .expect("the screen");
    let mut mesh = (*screen.mesh).clone();
    // u from -0.3 to 1.7 across, v from 0.2 to 1.4 down: the picture twice
    // over across, a seam a third of the way and another near the right.
    for uv in &mut mesh.uvs {
        *uv = [uv[0] * 2.0 - 0.3, uv[1] * 1.2 + 0.2];
    }
    screen.mesh = std::sync::Arc::new(mesh);
    screen.mesh_key ^= 0x5eed;
    screen.paint = Paint::Output {
        output: a,
        from: CanvasFrom::Uv {
            region: [0.0, 0.0, 1.0, 1.0],
            wrap: true,
        },
    };
    let (g, c) = both(&gpu, &mut r, &show, &scene, p);
    let away_from_seams = |x: u32, y: u32| {
        let at = unpack_place(c.place[(y * SIZE.0 + x) as usize]);
        at.iter().all(|v| (0.04..=0.96).contains(v))
    };
    let got = agree_where(&g, &c, &away_from_seams);
    enough(got, 800);
    // Wrapped: the places past the picture's edge came back round.
    let wrapped = (0..SIZE.1)
        .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
        .filter(|&(x, _)| x < SIZE.0 / 8)
        .filter(|&(x, y)| unpack_place(c.place[(y * SIZE.0 + x) as usize])[0] > 0.6)
        .count();
    assert!(wrapped > 50, "{wrapped}");
}

/// Two screens of one laid-out canvas at different depths, seen from away
/// from the seat: where the front one's edge stands before the back one,
/// the picture jumps. No pixel on that silhouette lands between the two
/// sides (as averaging the four samples' places would put it, a line of
/// the wrong part of the picture): each is near the reference's place
/// there or at a neighbour.
#[test]
fn a_silhouette_between_two_thrown_screens_bakes_no_line_of_the_wrong_part() {
    use crate::stage3d::layout::tests::{screens_seen, seat_show};
    let Some(gpu) = test_gpu() else { return };
    let mut r = Renderer::new(&gpu);
    let (mut show, _, [_, back, _], p) = seat_show();
    // The back screen made big and six metres behind the front one, which
    // stands before it from the projector off to the right: the picture
    // jumps by a fifth of it and more where the front one's edge is.
    let b = show.stage3d.surface_mut(back).unwrap();
    b.shape = crate::stage3d::SurfaceShape::Flat {
        width: 10.0,
        height: 6.0,
    };
    b.placement = crate::stage3d::Placement {
        position: [0.0, 1.5, -6.0],
        ..Default::default()
    };
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position = [4.0, 1.5, 6.0];
    pr.placement.yaw = 32.0;
    let still = still_of(&show);
    let (g, c) = both(&gpu, &mut r, &show, &still, p);
    let seen = screens_seen(&still, show.projector(p).unwrap(), SIZE);
    let (w, h) = SIZE;
    let at = |m: &CpuMap, x: u32, y: u32| {
        let i = (y * w + x) as usize;
        (unpack_how(m.how[i]).feed, unpack_place(m.place[i]))
    };
    let (mut silhouettes, mut big_jumps) = (0, 0);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let (feed, got) = at(&g, x, y);
            if feed.is_none() {
                continue;
            }
            // Two screens met round about: a silhouette.
            let here = seen[(y * w + x) as usize];
            let around: Vec<(u32, u32)> = (y - 1..y + 2)
                .flat_map(|ny| (x - 1..x + 2).map(move |nx| (nx, ny)))
                .collect();
            let two = around.iter().any(|(nx, ny)| {
                let s = seen[(ny * w + nx) as usize];
                s.is_some() && here.is_some() && s != here
            });
            if !two {
                continue;
            }
            silhouettes += 1;
            let near: Vec<[f32; 2]> = around
                .iter()
                .filter_map(|(nx, ny)| {
                    let (f, p) = at(&c, *nx, *ny);
                    f.map(|_| p)
                })
                .collect();
            let spread = near
                .iter()
                .flat_map(|a| near.iter().map(move |b| apart(*a, *b)))
                .fold(0.0, f32::max);
            if spread > 0.15 {
                big_jumps += 1;
            }
            let off = near
                .iter()
                .map(|p| apart(*p, got))
                .fold(f32::INFINITY, f32::min);
            assert!(
                off < 0.05,
                "at ({x}, {y}) the card has {got:?}, nowhere near {near:?}"
            );
        }
    }
    assert!(
        silhouettes > 10 && big_jumps > 5,
        "the projector sees the screens meet, with a jump: {silhouettes} {big_jumps}"
    );
}

/// How far apart two places are (the larger of across and down).
fn apart(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}
