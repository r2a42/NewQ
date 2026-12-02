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

/// Interior pixels (all eight neighbours seeing the same feed) agree on
/// the feed and, where one is seen, on the place within a share of a pixel.
/// (pixels compared, of them showing a feed).
fn agree(g: &CpuMap, c: &CpuMap) -> (usize, usize) {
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
    let Some(gpu) = test_gpu() else { return };
    let dir = std::env::temp_dir().join(format!("newq-model-bake-{shift}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut r = Renderer::new(&gpu);
    {
        let path = dir.join(format!("panel{shift}.obj"));
        std::fs::write(&path, panel(shift)).unwrap();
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
        let (model, checks) = loaded_model(&file, &k, "panel.obj").unwrap();
        assert_eq!(checks.uvs, UvLayout::Fine);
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
        let (compared, shown) = agree(&read_map(&gpu, &baked), &cpu);
        assert!(compared > 1000 && shown > 500, "{compared} {shown}");
        // Upside down: the top of what the projector sees is the picture's
        // bottom.
        let top = unpack_place(cpu.place[(8 * SIZE.0 + SIZE.0 / 2) as usize]);
        assert!(top[1] > 0.5, "shift {shift}: {top:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
