//! A mapped projector's map baked on the card (lavapipe under
//! `WGPU_BACKEND=vulkan`; skipped with no GPU adapter unless
//! `NEWQ_REQUIRE_GPU` is set) for a screen made of a model file, read by the
//! real loader, against the CPU reference (`lensmap::reference_with`).

use super::*;
use crate::gpu::Gpu;
use crate::mapped::{CpuMap, LensMap, unpack_how, unpack_place};
use crate::render3d::Renderer;
use crate::render3d::bake::Bake;
use crate::stage3d::lensmap::{feeds_for, map_key, reference_with, still_key, still_scene};
use crate::stage3d::load::{Found, read_model_file};
use crate::stage3d::{Feed, LoadedModels};
use std::sync::Arc;

const SIZE: (u32, u32) = (64, 36);

fn test_gpu() -> Option<Gpu> {
    let gpu = Gpu::headless();
    if gpu.is_none() {
        assert!(
            std::env::var_os("NEWQ_REQUIRE_GPU").is_none(),
            "NEWQ_REQUIRE_GPU is set but there is no GPU adapter"
        );
    }
    gpu
}

/// A texture's pixels, rows packed.
fn read(gpu: &Gpu, tex: &wgpu::Texture) -> Vec<[u8; 4]> {
    let (w, h) = (tex.width(), tex.height());
    let row = (w * 4).next_multiple_of(256);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("model map readback"),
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

pub(crate) fn read_map(gpu: &Gpu, map: &LensMap) -> CpuMap {
    CpuMap {
        size: map.size,
        place: read(gpu, &map.place),
        how: read(gpu, &map.how),
        depth: None,
        depth_range: map.depth_range,
        feeds: map.feeds.clone(),
    }
}

/// Interior pixels (all eight neighbours seeing the same feed) agree on
/// the feed and, where one is seen, on the place within a share of a pixel.
/// (pixels compared, of them showing a feed).
pub(crate) fn agree(g: &CpuMap, c: &CpuMap) -> (usize, usize) {
    assert_eq!(g.feeds, c.feeds);
    let (w, h) = c.size;
    let feed = |m: &CpuMap, x: u32, y: u32| unpack_how(m.how[(y * w + x) as usize]).feed;
    let place = |m: &CpuMap, x: u32, y: u32| unpack_place(m.place[(y * w + x) as usize]);
    let (mut compared, mut shown) = (0, 0);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let want = feed(c, x, y);
            let edge = (y - 1..y + 2)
                .flat_map(|ny| (x - 1..x + 2).map(move |nx| (nx, ny)))
                .any(|(nx, ny)| feed(c, nx, ny) != want);
            if edge {
                continue;
            }
            assert_eq!(feed(g, x, y), want, "the feed at ({x}, {y})");
            compared += 1;
            if want.is_some() {
                shown += 1;
                let (a, b) = (place(g, x, y), place(c, x, y));
                let step = [place(c, x + 1, y), place(c, x, y + 1)]
                    .iter()
                    .map(|n| (n[0] - b[0]).abs().max((n[1] - b[1]).abs()))
                    .fold(0.0f32, f32::max);
                let off = (a[0] - b[0]).abs().max((a[1] - b[1]).abs());
                assert!(
                    off <= 3e-5 + 0.05 * step,
                    "the place at ({x}, {y}): {a:?} on the card, {b:?} worked out"
                );
            }
        }
    }
    (compared, shown)
}

/// A 4 m by 2.25 m panel facing the audience, its picture layout turned
/// upside down and moved `shift` pictures across (a whole number: wrapped,
/// the same picture), in a file of its own.
fn panel(shift: f32) -> String {
    let mut s = String::from("v -2 -1.125 0\nv 2 -1.125 0\nv 2 1.125 0\nv -2 1.125 0\n");
    // OBJ's v is 0 at the bottom: upside down, its top is at the bottom.
    for (u, v) in [(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)] {
        s.push_str(&format!("vt {} {}\n", u + shift, v));
    }
    s.push_str("o Panel\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\n");
    s
}

#[test]
fn a_mapped_projector_on_a_model_screen_bakes_as_the_reference_works_it_out() {
    bake_against_reference(0.0);
}

/// The same with its picture layout a whole picture over (UVs 1..2): the
/// bake wraps them as the reference does (decision 3 of the plan).
#[test]
fn a_model_screens_layout_outside_the_picture_bakes_wrapped() {
    bake_against_reference(1.0);
}

fn bake_against_reference(shift: f32) {
    let Some((gpu_map, cpu)) = bake_model(&panel(shift), &format!("panel{shift}")) else {
        return;
    };
    let (compared, shown) = agree(&gpu_map, &cpu);
    assert!(compared > 1000 && shown > 500, "{compared} {shown}");
    // Upside down: the top of what the projector sees is the picture's
    // bottom.
    let top = unpack_place(cpu.place[(8 * SIZE.0 + SIZE.0 / 2) as usize]);
    assert!(top[1] > 0.5, "shift {shift}: {top:?}");
}

/// The OBJ `obj` (its object "Panel") as the flat screen of
/// `lensmap::tests::flat_show`, mapped from a little off centre: the
/// card's map and the reference's. None with no GPU.
fn bake_model(obj: &str, name: &str) -> Option<(CpuMap, CpuMap)> {
    let gpu = test_gpu()?;
    let dir = std::env::temp_dir().join(format!("newq-model-bake-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut r = Renderer::new(&gpu);
    let path = dir.join(format!("{name}.obj"));
    std::fs::write(&path, obj).unwrap();
    let (mut show, a, s, p) = crate::stage3d::lensmap::tests::flat_show();
    let file = read_model_file(&path, &|q| Found::Here(q.to_path_buf())).unwrap();
    let info = file.object(Some("Panel")).unwrap();
    let shape = crate::ui::stage_edit::model_shape(
        path.clone(),
        Some("Panel".into()),
        &info,
        LengthUnit::Metres,
        UpAxis::Y,
    )
    .unwrap();
    let k = ModelKey::of(&shape).unwrap();
    let (model, _) = loaded_model(&file, &k, "panel.obj").unwrap();
    {
        let sf = show.stage3d.surface_mut(s).unwrap();
        sf.shape = shape;
        sf.feed = Feed::Display {
            output: a,
            region: WHOLE,
        };
    }
    let mut models = LoadedModels::default();
    models.read.insert(k, Arc::new(model));
    let scene = show.stage3d.scene(&show, None, &models);
    let still = still_scene(&show, &scene);
    let pr = show.projector_mut(p).unwrap();
    pr.placement.position[0] = 0.4;
    pr.placement.position[2] *= 1.3;
    let pr = show.projector(p).unwrap();
    let aspect = pr.aspect(SIZE);
    let feeds = feeds_for(&show, p);
    assert_eq!(feeds, vec![a], "the model screen is mapped");
    let key = map_key(still_key(&still), pr, aspect, SIZE, false, &feeds);
    let baked = r
        .bake(
            &gpu,
            &Bake {
                scene: &still,
                projector: pr,
                aspect,
                size: SIZE,
                key,
                feeds: &feeds,
                depth: false,
            },
        )
        .expect("baked");
    let cpu = reference_with(&still, pr, SIZE, aspect, &feeds);
    let _ = std::fs::remove_dir_all(&dir);
    Some((read_map(&gpu, &baked), cpu))
}

/// A panel of two halves whose picture layouts are swapped (the left half
/// shows the picture's right half: islands with a jump between them), and
/// one whose layout crosses the picture's edge (wrapped, a jump from 1 to
/// 0): no projector pixel on the seam lands in the middle of the picture,
/// as averaging the places either side would put it. Every pixel's place
/// is near the reference's there or at a neighbour.
#[test]
fn a_seam_in_a_models_picture_layout_bakes_no_line_across_the_picture() {
    // (Seams a little off the middle, so not on a pixel's edge.)
    let halves = "v -2 -1.125 0\nv 0.13 -1.125 0\nv 0.13 1.125 0\nv -2 1.125 0\n\
                  v 0.13 -1.125 0\nv 2 -1.125 0\nv 2 1.125 0\nv 0.13 1.125 0\n\
                  vt 0.5 0\nvt 1 0\nvt 1 1\nvt 0.5 1\nvt 0 0\nvt 0.5 0\nvt 0.5 1\nvt 0 1\n\
                  o Panel\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\nf 5/5 6/6 7/7\nf 5/5 7/7 8/8\n";
    let across = "v -2 -1.125 0\nv 2 -1.125 0\nv 2 1.125 0\nv -2 1.125 0\n\
                  vt 0.47 0\nvt 1.47 0\nvt 1.47 1\nvt 0.47 1\n\
                  o Panel\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\n";
    for (name, obj) in [("halves", halves), ("across", across)] {
        let Some((g, c)) = bake_model(obj, name) else {
            return;
        };
        let (w, h) = c.size;
        let at = |m: &CpuMap, x: u32, y: u32| {
            let i = (y * w + x) as usize;
            (unpack_how(m.how[i]).feed, unpack_place(m.place[i]))
        };
        let mut seen_seam = false;
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let (feed, got) = at(&g, x, y);
                if feed.is_none() || at(&c, x, y).0.is_none() {
                    continue;
                }
                // The reference's places here and round about.
                let near: Vec<[f32; 2]> = (y - 1..y + 2)
                    .flat_map(|ny| (x - 1..x + 2).map(move |nx| (nx, ny)))
                    .filter_map(|(nx, ny)| {
                        let (f, p) = at(&c, nx, ny);
                        f.map(|_| p)
                    })
                    .collect();
                let spread = near
                    .iter()
                    .map(|p| (p[0] - near[0][0]).abs())
                    .fold(0.0, f32::max);
                seen_seam |= spread > 0.3;
                let off = near
                    .iter()
                    .map(|p| (p[0] - got[0]).abs().max((p[1] - got[1]).abs()))
                    .fold(f32::INFINITY, f32::min);
                assert!(
                    off < 0.05,
                    "{name}: at ({x}, {y}) the card has {got:?}, nowhere near {near:?}"
                );
            }
        }
        assert!(seen_seam, "{name}: the projector sees the seam");
    }
}
