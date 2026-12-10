//! Shader cues' pictures on a real graphics device (lavapipe in CI): drawn
//! by the thread into a layer's texture, then put on a display by the
//! compositor like any layer; a shader that doesn't compile is told in
//! words and draws nothing.

use super::*;
use crate::fx::VideoFx;
use crate::gpu::{DrawGroup, DrawLayer, Geometry, Slot, corner_pin};
use crate::show::{ColorAdjust, Fit, LayerTransform};
use std::time::{Duration, Instant};

pub(crate) fn gpu() -> Option<Gpu> {
    let gpu = Gpu::headless();
    if gpu.is_none() && std::env::var_os("NEWQ_REQUIRE_GPU").is_some() {
        panic!("NEWQ_REQUIRE_GPU is set but there is no GPU adapter");
    }
    gpu
}

/// Wait for `cond`, failing after a generous limit.
fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !cond() {
        assert!(t0.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `tex` put on a display of `size` by the compositor, read back (RGBA rows).
pub(crate) fn composite(gpu: &Gpu, tex: &LayerTexture, size: (u32, u32)) -> Vec<u8> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("display"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let pipeline = gpu.compositor.pipeline(&gpu.device, format);
    let pin = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let groups = [DrawGroup {
        layers: vec![DrawLayer {
            texture: tex,
            opacity: 1.0,
            fit: Fit::Stretch,
            transform: LayerTransform::default(),
            color: ColorAdjust::default(),
            fx: VideoFx::default(),
            mix: &crate::layer_mix::PLAIN,
        }],
        geometry: Geometry {
            canvas: size,
            warp: pin,
            pin,
            mesh: None,
            slice: Geometry::WHOLE,
        },
    }];
    let draw = gpu.composite(&pipeline, Slot::Window(0), &view, &groups, None);
    let row = (size.0 * 4).div_ceil(256) * 256;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(row * size.1),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size.1),
            },
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    gpu.submit([draw, encoder.finish()]);
    let slice = readback.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let data = slice.get_mapped_range().expect("mapped");
    let mut out = Vec::with_capacity((size.0 * size.1 * 4) as usize);
    for y in 0..size.1 {
        let at = (y * row) as usize;
        out.extend_from_slice(&data[at..at + (size.0 * 4) as usize]);
    }
    out
}

const LEVEL: &str = "// @param level float 0.25 0 1
// @param tint color 0 0 0 1
fn shade(uv: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(param_level(), uv.x, newq.time / 10.0, param_tint().a);
}
";

#[test]
fn a_shader_draws_its_picture_with_its_time_and_parameters_as_a_layer() {
    let Some(gpu) = gpu() else {
        return;
    };
    let runner = ShaderRunner::spawn(gpu.clone()).unwrap();
    let src = Arc::new(ShaderSource::from_text(LEVEL));
    assert!(src.warnings.is_empty());
    let target = Arc::new(LayerTexture::new_target(&gpu, 64, 36));
    assert!(!target.is_filled());
    let uniforms = shader::uniform_bytes(5.0, 1.0, (64, 36), &[[0.75, 0.0, 0.0, 0.0], [0.0; 4]]);
    let stamp = target.stamp();
    runner.draw(src.clone(), target.clone(), uniforms);
    wait_for("the picture", || runner.drawn() >= 1);
    assert_eq!(status(src.id), Some(Ok(())));
    assert!(
        target.is_filled() && target.stamp() != stamp,
        "a new picture"
    );
    let px = composite(&gpu, &target, (64, 36));
    // Red is the parameter (0.75), green follows across, blue is the time
    // (5 s of 10), alpha the colour's (0: the cue's own value, not the file's 1).
    let at = |x: usize, y: usize| &px[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    let near = |a: u8, b: u8| (i32::from(a) - i32::from(b)).abs() <= 3;
    let left = at(0, 18);
    assert!(near(left[0], 0), "transparent over black: {left:?}");
    // With alpha 1 the colours show.
    let opaque = shader::uniform_bytes(
        5.0,
        1.0,
        (64, 36),
        &[[0.75, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
    );
    // (The same target again: drawn once a refresh has gone by.)
    while !runner.draw(src.clone(), target.clone(), opaque) {
        std::thread::sleep(Duration::from_millis(2));
    }
    wait_for("the second picture", || runner.drawn() >= 2);
    let px = composite(&gpu, &target, (64, 36));
    let at = |x: usize, y: usize| px[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4].to_vec();
    let (left, right) = (at(0, 18), at(63, 18));
    assert!(near(left[0], 191) && near(left[2], 128), "{left:?}");
    assert!(left[1] < 8 && right[1] > 245, "{left:?} {right:?}");
    assert!(near(right[0], 191), "{right:?}");
}

#[test]
fn a_shader_that_does_not_compile_says_why_and_draws_nothing() {
    let Some(gpu) = gpu() else {
        return;
    };
    let runner = ShaderRunner::spawn(gpu.clone()).unwrap();
    let cases = [
        // A vec3 where a vec4 is wanted: on the file's line 2.
        (
            "fn shade(uv: vec2<f32>) -> vec4<f32> {\n    return vec3<f32>(1.0);\n}\n",
            "line 2",
        ),
        // No shade at all.
        (
            "fn paint(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(1.0); }\n",
            "fn shade",
        ),
        // Not WGSL.
        ("void main() { gl_FragColor = vec4(1.0); }\n", "line 1"),
    ];
    for (text, says) in cases {
        let src = Arc::new(ShaderSource::from_text(text));
        let target = Arc::new(LayerTexture::new_target(&gpu, 16, 16));
        runner.draw(src.clone(), target.clone(), [0u8; UNIFORM_BYTES]);
        wait_for("its status", || status(src.id).is_some());
        let err = status(src.id).unwrap().expect_err("it doesn't compile");
        assert!(err.contains(says), "{err:?} should say {says:?}");
        assert!(
            !target.is_filled(),
            "nothing drawn: the layer is never shown"
        );
        // Checked the same way off the graphics card.
        assert!(check(&src).is_err());
    }
    // The thread goes on: a good one after them draws.
    let good = Arc::new(ShaderSource::from_text(LEVEL));
    let target = Arc::new(LayerTexture::new_target(&gpu, 16, 16));
    runner.draw(good, target.clone(), [0u8; UNIFORM_BYTES]);
    wait_for("the good one", || target.is_filled());
}

#[test]
fn a_target_is_drawn_at_most_once_a_refresh() {
    let every = Duration::from_millis(16);
    let t = Instant::now();
    assert!(due(None, t, every), "the first picture at once");
    let at = |ms: u64| t.checked_add(Duration::from_millis(ms)).unwrap();
    assert!(!due(Some(t), at(5), every));
    assert!(!due(Some(t), at(14), every));
    assert!(due(Some(t), at(15), every), "a little early is near enough");
    assert!(due(Some(t), at(40), every));
    // A clock that seems to go back never panics, and waits.
    assert!(!due(Some(at(40)), t, every));
}

#[test]
fn a_program_slower_than_a_refresh_is_asked_for_less_often() {
    let every = Duration::from_millis(16);
    assert_eq!(interval(every, None), every);
    assert_eq!(interval(every, Some(Duration::from_millis(4))), every);
    assert_eq!(
        interval(every, Some(Duration::from_millis(40))),
        Duration::from_millis(50)
    );
}

/// Each batch is waited for on the card before the next, and its time kept
/// for its program: a draw's cost is known once it has been drawn.
#[test]
fn a_batch_is_done_on_the_card_before_the_next_and_its_cost_kept() {
    let Some(gpu) = gpu() else {
        return;
    };
    let runner = ShaderRunner::spawn(gpu.clone()).unwrap();
    let src = Arc::new(ShaderSource::from_text(LEVEL));
    let target = Arc::new(LayerTexture::new_target(&gpu, 64, 36));
    runner.draw(src.clone(), target.clone(), [0u8; UNIFORM_BYTES]);
    wait_for("the picture", || runner.drawn() >= 1);
    assert!(runner.shared.costs.lock().contains_key(&src.id));
}

/// A program drawing when the card was lost is marked as having stopped it,
/// and neither compiled nor drawn again (on this device or a new one).
#[test]
fn a_shader_that_stopped_the_card_is_not_drawn_again() {
    let src = Arc::new(ShaderSource::from_text(
        "fn shade(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(uv.x, 0.25, 0.5, 1.0); }\n",
    ));
    assert!(
        !after_batch(false, true, &[src.id]),
        "a batch that was done"
    );
    assert!(after_batch(true, true, &[src.id]));
    assert_eq!(status(src.id), Some(Err(STOPPED_THE_CARD.into())));
    let Some(gpu) = gpu() else {
        return;
    };
    let runner = ShaderRunner::spawn(gpu.clone()).unwrap();
    let stopped = Arc::new(LayerTexture::new_target(&gpu, 16, 16));
    runner.draw(src.clone(), stopped.clone(), [0u8; UNIFORM_BYTES]);
    // A good one after it is drawn; by then the other was taken up.
    let good = Arc::new(LayerTexture::new_target(&gpu, 16, 16));
    runner.draw(
        Arc::new(ShaderSource::from_text(LEVEL)),
        good.clone(),
        [0u8; UNIFORM_BYTES],
    );
    wait_for("the good one", || good.is_filled());
    assert!(!stopped.is_filled(), "never drawn again");
    assert_eq!(status(src.id), Some(Err(STOPPED_THE_CARD.into())));
}

#[test]
fn a_runner_whose_thread_has_gone_says_so_and_draws_nothing() {
    let Some(gpu) = gpu() else {
        return;
    };
    let runner = ShaderRunner::without_thread();
    assert!(!runner.is_dead());
    let target = Arc::new(LayerTexture::new_target(&gpu, 16, 16));
    let src = Arc::new(ShaderSource::from_text(LEVEL));
    assert!(!runner.draw(src.clone(), target.clone(), [0u8; UNIFORM_BYTES]));
    assert!(runner.is_dead(), "the app starts another");
    assert!(!runner.draw(src, target, [0u8; UNIFORM_BYTES]));
}

#[test]
fn a_shader_file_over_a_megabyte_is_refused_in_words() {
    let dir = std::env::temp_dir().join(format!("newq_test_big_shader_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let big = dir.join("big.wgsl");
    std::fs::write(&big, vec![b'/'; (MAX_FILE + 10) as usize]).unwrap();
    let err = ShaderSource::read(&big).expect_err("refused");
    assert!(err.contains("over 1 MB"), "{err}");
    let small = dir.join("small.wgsl");
    std::fs::write(&small, LEVEL).unwrap();
    assert!(ShaderSource::read(&small).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
