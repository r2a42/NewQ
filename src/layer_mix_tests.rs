//! Blend modes and masks drawn by the compositor on a real device
//! (lavapipe in CI), against the CPU's sums (`layer_mix::reference`,
//! `shape_reference`), at 8 bits and at 16 (`Rgba16Float`, as a 16-bit
//! display composites).

use super::*;
use crate::deep::tests::{gpu, halves, read, target_of};
use crate::fx::VideoFx;
use crate::gpu::{DrawGroup, DrawLayer, Geometry, Gpu, LayerTexture, Slot, corner_pin};
use crate::show::{ColorAdjust, MaskKind};

const SIZE: (u32, u32) = (64, 48);
const EIGHT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const SIXTEEN: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

fn solid(gpu: &Gpu, rgba: [u8; 4]) -> LayerTexture {
    let t = LayerTexture::new_rgba(gpu, 2, 2);
    t.upload_rgba(&gpu.queue, &rgba.repeat(4));
    t
}

fn picture(gpu: &Gpu, (w, h): (u32, u32), px: impl Fn(u32, u32) -> [u8; 4]) -> LayerTexture {
    let t = LayerTexture::new_rgba(gpu, w, h);
    let px = &px;
    let data: Vec<u8> = (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| px(x, y)))
        .collect();
    t.upload_rgba(&gpu.queue, &data);
    t
}

fn geometry() -> Geometry {
    let pin = corner_pin(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    Geometry {
        canvas: SIZE,
        warp: pin,
        pin,
        mesh: None,
        slice: Geometry::WHOLE,
    }
}

fn layer<'a>(texture: &'a LayerTexture, opacity: f32, mix: &'a LayerMix) -> DrawLayer<'a> {
    DrawLayer {
        texture,
        opacity,
        fit: Fit::Stretch,
        transform: LayerTransform::default(),
        color: ColorAdjust::default(),
        fx: VideoFx::default(),
        mix,
    }
}

/// The layers drawn into a `format` target of `SIZE`: each pixel's red,
/// green, blue and alpha as numbers 0..1.
fn draw(gpu: &Gpu, format: wgpu::TextureFormat, layers: Vec<DrawLayer>) -> Vec<[f32; 4]> {
    let target = target_of(gpu, format, SIZE);
    let view = target.create_view(&Default::default());
    let pipeline = gpu.compositor.pipeline(&gpu.device, format);
    let groups = [DrawGroup {
        layers,
        geometry: geometry(),
    }];
    let cmd = gpu.composite(&pipeline, Slot::Window(0), &view, &groups, None);
    let bytes = read(gpu, &target, vec![cmd]);
    let values: Vec<f32> = if format == SIXTEEN {
        halves(&bytes)
    } else {
        bytes.iter().map(|b| f32::from(*b) / 255.0).collect()
    };
    values.as_chunks::<4>().0.to_vec()
}

fn at(px: &[[f32; 4]], x: u32, y: u32) -> [f32; 4] {
    px[(y * SIZE.0 + x) as usize]
}

fn unit(c: [u8; 4]) -> [f32; 3] {
    [c[0], c[1], c[2]].map(|v| f32::from(v) / 255.0)
}

fn blended(mode: BlendMode) -> LayerMix {
    LayerMix {
        blend: mode,
        ..Default::default()
    }
}

#[test]
fn every_blend_mode_is_what_the_reference_says_at_8_and_16_bits() {
    let Some(gpu) = gpu() else { return };
    let pairs = [
        ([51, 153, 230, 255], [179, 77, 26, 255]),
        ([230, 26, 128, 255], [64, 191, 128, 255]),
        // A see-through top: its own alpha is in `a` with the opacity.
        ([200, 100, 40, 128], [90, 140, 220, 255]),
    ];
    for format in [EIGHT, SIXTEEN] {
        let step = if format == EIGHT { 1.01 / 255.0 } else { 0.002 };
        for mode in BlendMode::ALL {
            let mix = blended(mode);
            for (top, under) in pairs {
                let (t, u) = (solid(&gpu, top), solid(&gpu, under));
                for opacity in [1.0, 0.5] {
                    let px = draw(
                        &gpu,
                        format,
                        vec![layer(&u, 1.0, &PLAIN), layer(&t, opacity, &mix)],
                    );
                    let a = f32::from(top[3]) / 255.0 * opacity;
                    let want = reference(mode, unit(top), a, unit(under));
                    let got = at(&px, 32, 24);
                    for i in 0..3 {
                        assert!(
                            (got[i] - want[i]).abs() <= step,
                            "{mode:?} at {format:?}, opacity {opacity}, {top:?} over {under:?}: \
                             got {got:?}, want {want:?}"
                        );
                    }
                    assert!((got[3] - 1.0).abs() <= step, "opaque: {got:?}");
                }
            }
        }
    }
}

#[test]
fn the_reference_is_what_each_mode_means() {
    let (s, u) = ([0.8, 0.2, 0.5], [0.5, 0.4, 0.9]);
    let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-6);
    assert!(near(reference(BlendMode::Normal, s, 1.0, u), s));
    assert!(near(reference(BlendMode::Normal, s, 0.0, u), u));
    assert!(near(reference(BlendMode::Add, s, 1.0, u), [1.0, 0.6, 1.0]));
    assert!(near(
        reference(BlendMode::Subtract, s, 1.0, u),
        [0.0, 0.2, 0.4]
    ));
    assert!(near(
        reference(BlendMode::Multiply, s, 1.0, u),
        [0.4, 0.08, 0.45]
    ));
    assert!(near(
        reference(BlendMode::Screen, s, 1.0, u),
        [0.9, 0.52, 0.95]
    ));
    assert!(near(
        reference(BlendMode::Lighten, s, 1.0, u),
        [0.8, 0.4, 0.9]
    ));
    assert!(near(
        reference(BlendMode::Darken, s, 1.0, u),
        [0.5, 0.2, 0.5]
    ));
    assert!(near(
        reference(BlendMode::Difference, s, 1.0, u),
        [0.3, 0.2, 0.4]
    ));
    // Overlay: Multiply (doubled) in the dark of what is under, Screen in its light.
    assert!(near(
        reference(BlendMode::Overlay, s, 1.0, u),
        [0.8, 0.16, 0.9]
    ));
    // Every mode at no alpha leaves what is under it.
    for mode in BlendMode::ALL {
        assert!(near(reference(mode, s, 0.0, u), u), "{mode:?}");
    }
    // Half alpha is half way, for the modes that mix (Add and Subtract add
    // half the light).
    assert!(near(
        reference(BlendMode::Multiply, s, 0.5, u),
        [0.45, 0.24, 0.675]
    ));
    assert!(near(reference(BlendMode::Add, s, 0.5, u), [0.9, 0.5, 1.0]));
}

#[test]
fn a_frame_with_nothing_blended_or_masked_makes_nothing_and_a_mask_over_all_changes_nothing() {
    let Some(gpu) = gpu() else { return };
    let under = picture(&gpu, SIZE, |x, y| [(x * 4) as u8, (y * 5) as u8, 90, 255]);
    let top = picture(&gpu, (16, 16), |x, y| {
        [200, (x * 16) as u8, (y * 16) as u8, 180]
    });
    let plain = draw(
        &gpu,
        EIGHT,
        vec![layer(&under, 1.0, &PLAIN), layer(&top, 0.6, &PLAIN)],
    );
    assert_eq!(
        gpu.compositor.mix.made(),
        (0, 0),
        "nothing made for plain layers"
    );
    // A mask that lets everything through draws the same, through the over
    // pipeline, in the same pass.
    let all = LayerMix {
        shape: Some(MaskShape {
            kind: MaskKind::Rectangle,
            width: 3.0,
            height: 3.0,
            feather: 0.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let masked = draw(
        &gpu,
        EIGHT,
        vec![layer(&under, 1.0, &PLAIN), layer(&top, 0.6, &all)],
    );
    assert_eq!(plain, masked);
    assert_eq!(
        gpu.compositor.mix.made(),
        (1, 0),
        "one pipeline, no scratch"
    );
}

#[test]
fn layers_above_and_below_blended_ones_stack_as_the_reference_says() {
    let Some(gpu) = gpu() else { return };
    let grey = solid(&gpu, [128, 128, 128, 255]);
    let red = solid(&gpu, [230, 60, 40, 255]);
    let blue = solid(&gpu, [30, 60, 220, 255]);
    let green = solid(&gpu, [40, 200, 90, 255]);
    // (A texture is drawn once a frame: a slot has one uniform.)
    let red_again = solid(&gpu, [230, 60, 40, 255]);
    let (multiply, screen) = (blended(BlendMode::Multiply), blended(BlendMode::Screen));
    for format in [EIGHT, SIXTEEN] {
        let step = if format == EIGHT { 2.5 / 255.0 } else { 0.003 };
        let px = draw(
            &gpu,
            format,
            vec![
                layer(&grey, 1.0, &PLAIN),
                layer(&red, 1.0, &multiply),
                layer(&blue, 0.5, &PLAIN),
                layer(&green, 0.7, &screen),
                layer(&red_again, 0.25, &PLAIN),
            ],
        );
        let mut want = unit([128, 128, 128, 255]);
        want = reference(BlendMode::Multiply, unit([230, 60, 40, 255]), 1.0, want);
        want = reference(BlendMode::Normal, unit([30, 60, 220, 255]), 0.5, want);
        want = reference(BlendMode::Screen, unit([40, 200, 90, 255]), 0.7, want);
        want = reference(BlendMode::Normal, unit([230, 60, 40, 255]), 0.25, want);
        let got = at(&px, 10, 10);
        for i in 0..3 {
            assert!(
                (got[i] - want[i]).abs() <= step,
                "{format:?}: got {got:?}, want {want:?}"
            );
        }
    }
    assert_eq!(
        gpu.compositor.mix.made().1,
        2,
        "a scratch for the slot at each format"
    );
}

#[test]
fn a_blended_layer_only_changes_where_it_is_drawn() {
    let Some(gpu) = gpu() else { return };
    let under = picture(&gpu, SIZE, |x, y| [(x * 4) as u8, (y * 5) as u8, 70, 255]);
    let white = solid(&gpu, [255, 255, 255, 255]);
    let diff = blended(BlendMode::Difference);
    let mut small = layer(&white, 1.0, &diff);
    small.transform = LayerTransform {
        scale_x: 0.25,
        scale_y: 0.25,
        ..Default::default()
    };
    let px = draw(&gpu, EIGHT, vec![layer(&under, 1.0, &PLAIN), small]);
    let alone = draw(&gpu, EIGHT, vec![layer(&under, 1.0, &PLAIN)]);
    // Outside the small square: what is under it, byte for byte.
    for (x, y) in [(2, 2), (60, 3), (5, 44), (20, 15)] {
        assert_eq!(at(&px, x, y), at(&alone, x, y), "({x}, {y})");
    }
    // Inside: white minus what is under it.
    let u = at(&alone, 32, 24);
    let got = at(&px, 32, 24);
    for i in 0..3 {
        assert!(
            (got[i] - (1.0 - u[i])).abs() <= 1.01 / 255.0,
            "{got:?} {u:?}"
        );
    }
}

/// White over black with a shape mask: each pixel's light against
/// `shape_reference` at its middle.
fn shape_row(gpu: &Gpu, shape: &MaskShape, format: wgpu::TextureFormat) -> f32 {
    let white = picture(gpu, SIZE, |_, _| [255, 255, 255, 255]);
    let mix = LayerMix {
        shape: Some(shape.clone()),
        ..Default::default()
    };
    let px = draw(gpu, format, vec![layer(&white, 1.0, &mix)]);
    let mut worst = 0.0f32;
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            let uv = [
                (x as f32 + 0.5) / SIZE.0 as f32,
                (y as f32 + 0.5) / SIZE.1 as f32,
            ];
            let want = shape_reference(shape, SIZE, uv);
            let got = at(&px, x, y)[0];
            worst = worst.max((got - want).abs());
        }
    }
    worst
}

#[test]
fn a_feathered_ellipse_and_rectangle_and_their_inverses_are_what_the_reference_says() {
    let Some(gpu) = gpu() else { return };
    let shapes = [
        MaskShape {
            kind: MaskKind::Ellipse,
            x: 0.05,
            y: -0.1,
            width: 0.7,
            height: 0.6,
            feather: 0.2,
            ..Default::default()
        },
        MaskShape {
            kind: MaskKind::Rectangle,
            x: -0.1,
            y: 0.0,
            width: 0.5,
            height: 0.5,
            feather: 0.1,
            ..Default::default()
        },
        MaskShape {
            kind: MaskKind::Ellipse,
            width: 0.5,
            height: 0.5,
            feather: 0.0,
            invert: true,
            ..Default::default()
        },
        MaskShape {
            kind: MaskKind::Rectangle,
            width: 0.6,
            height: 0.3,
            feather: 0.3,
            invert: true,
            ..Default::default()
        },
    ];
    for shape in &shapes {
        for format in [EIGHT, SIXTEEN] {
            let worst = shape_row(&gpu, shape, format);
            assert!(
                worst <= 2.0 / 255.0,
                "{shape:?} at {format:?}: off by {worst}"
            );
        }
    }
    // The feather is soft: a wide one has many levels across its edge, a hard
    // one none between black and white but its one antialiased pixel.
    let soft = &shapes[0];
    let row: Vec<f32> = (0..SIZE.0)
        .map(|x| shape_reference(soft, SIZE, [(x as f32 + 0.5) / 64.0, 0.4]))
        .collect();
    let between = row.iter().filter(|v| **v > 0.02 && **v < 0.98).count();
    assert!(between >= 8, "{row:?}");
    // Inverted: dark in the middle, light at the corners.
    assert!(shape_reference(&shapes[2], SIZE, [0.5, 0.5]) < 0.01);
    assert!(shape_reference(&shapes[2], SIZE, [0.02, 0.02]) > 0.99);
}

#[test]
fn a_luma_or_alpha_mask_picture_masks_as_its_light_or_alpha_says() {
    let Some(gpu) = gpu() else { return };
    let white = picture(&gpu, SIZE, |_, _| [255, 255, 255, 255]);
    // Light across, alpha down.
    let mask = Arc::new(picture(&gpu, SIZE, |x, y| {
        let l = (x * 4) as u8;
        [l, l, l, (255 - y * 5) as u8]
    }));
    for (alpha, invert) in [(false, false), (true, false), (false, true), (true, true)] {
        let mix = LayerMix {
            picture: Some(MaskSource {
                from: MaskTexture::Own(mask.clone()),
                alpha,
                invert,
            }),
            ..Default::default()
        };
        let px = draw(&gpu, EIGHT, vec![layer(&white, 1.0, &mix)]);
        for (x, y) in [(3, 3), (40, 10), (20, 40), (63, 47)] {
            let (l, a) = ((x * 4) as f32 / 255.0, (255 - y * 5) as f32 / 255.0);
            let mut want = if alpha { a } else { l * a };
            if invert {
                want = 1.0 - want;
            }
            let got = at(&px, x, y)[0];
            assert!(
                (got - want).abs() <= 1.5 / 255.0,
                "alpha {alpha}, invert {invert}, ({x}, {y}): got {got}, want {want}"
            );
        }
    }
    // A mask file not read yet shows nothing, inverted or not: never the
    // whole picture at GO.
    for invert in [false, true] {
        let mix = LayerMix {
            picture: Some(MaskSource {
                from: MaskTexture::NotReady,
                alpha: false,
                invert,
            }),
            ..Default::default()
        };
        assert_eq!(MixUniform::of(&mix, SIZE).mix[2], 4);
        let px = draw(&gpu, EIGHT, vec![layer(&white, 1.0, &mix)]);
        assert_eq!(at(&px, 32, 24)[0], 0.0, "invert {invert}");
    }
    // A track matte not up shows nothing (all of it, inverted).
    for invert in [false, true] {
        let mix = LayerMix {
            picture: Some(MaskSource {
                from: MaskTexture::Missing,
                alpha: false,
                invert,
            }),
            ..Default::default()
        };
        let px = draw(&gpu, EIGHT, vec![layer(&white, 1.0, &mix)]);
        let want = if invert { 1.0 } else { 0.0 };
        assert_eq!(at(&px, 32, 24)[0], want);
    }
}

/// A luma mask from a PNG file, read as the engine reads one
/// (`engine::masks::read_mask`) and drawn: a ramp across the picture.
#[test]
fn a_luma_mask_from_a_png_file_masks_as_its_light_says() {
    let Some(gpu) = gpu() else { return };
    let dir = std::env::temp_dir().join(format!("newq_mask_png_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ramp.png");
    image::RgbaImage::from_fn(SIZE.0, SIZE.1, |x, _| {
        let v = (x * 4) as u8;
        image::Rgba([v, v, v, 255])
    })
    .save(&path)
    .unwrap();
    let img = crate::engine::masks::read_mask(&path).unwrap();
    let mask = Arc::new(LayerTexture::new_rgba(&gpu, img.width, img.height));
    mask.upload_rgba(&gpu.queue, &img.data);
    let white = picture(&gpu, SIZE, |_, _| [255, 255, 255, 255]);
    let mix = LayerMix {
        picture: Some(MaskSource {
            from: MaskTexture::Own(mask),
            alpha: false,
            invert: false,
        }),
        ..Default::default()
    };
    let px = draw(&gpu, EIGHT, vec![layer(&white, 1.0, &mix)]);
    for x in [0, 10, 31, 50, 63] {
        let want = (x * 4) as f32 / 255.0;
        let got = at(&px, x, 20)[0];
        assert!((got - want).abs() <= 1.5 / 255.0, "x {x}: {got} vs {want}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_track_matte_masks_where_the_matte_is_drawn_at_its_opacity() {
    let Some(gpu) = gpu() else { return };
    let red = solid(&gpu, [255, 0, 0, 255]);
    // The matte: white on its left half, black on its right, placed in the
    // display's top-left quarter.
    let matte = Arc::new(picture(&gpu, (32, 32), |x, _| {
        if x < 16 {
            [255, 255, 255, 255]
        } else {
            [0, 0, 0, 255]
        }
    }));
    let transform = LayerTransform {
        x: -0.25,
        y: -0.25,
        scale_x: 0.5,
        scale_y: 0.5,
        ..Default::default()
    };
    for opacity in [1.0f32, 0.5] {
        let mix = LayerMix {
            picture: Some(MaskSource {
                from: MaskTexture::Layer {
                    texture: matte.clone(),
                    fit: Fit::Stretch,
                    transform,
                    opacity,
                },
                alpha: false,
                invert: false,
            }),
            ..Default::default()
        };
        let px = draw(&gpu, EIGHT, vec![layer(&red, 1.0, &mix)]);
        // The matte's white half: x 0..16, y 0..24 of the 64 x 48 display.
        let red_at = |x, y| at(&px, x, y)[0];
        assert!(
            (red_at(4, 6) - opacity).abs() <= 1.0 / 255.0,
            "{}",
            red_at(4, 6)
        );
        assert!((red_at(12, 20) - opacity).abs() <= 1.0 / 255.0);
        // Its black half and outside it: nothing.
        assert_eq!(red_at(24, 6), 0.0);
        assert_eq!(red_at(40, 30), 0.0);
        assert_eq!(red_at(8, 40), 0.0);
    }
}

#[test]
fn a_mask_follows_its_picture_moved_scaled_and_cropped() {
    let Some(gpu) = gpu() else { return };
    let white = picture(&gpu, (32, 32), |_, _| [255, 255, 255, 255]);
    // A hard rectangle over the left half of the picture.
    let mix = LayerMix {
        shape: Some(MaskShape {
            kind: MaskKind::Rectangle,
            x: -0.25,
            width: 0.5,
            height: 1.0,
            feather: 0.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut l = layer(&white, 1.0, &mix);
    // The picture on the right half of the display.
    l.transform = LayerTransform {
        x: 0.25,
        scale_x: 0.5,
        ..Default::default()
    };
    let px = draw(&gpu, EIGHT, vec![l]);
    // Its left half (display x 32..48) shows, its right (48..64) doesn't.
    assert_eq!(at(&px, 36, 24)[0], 1.0);
    assert_eq!(at(&px, 56, 24)[0], 0.0);
    assert_eq!(at(&px, 10, 24)[0], 0.0, "nothing where the picture isn't");
}

#[test]
fn the_canvas_to_matte_rows_undo_the_placement() {
    let Some(gpu) = gpu() else { return };
    let t = LayerTexture::new_rgba(&gpu, 40, 20);
    let transform = LayerTransform {
        x: 0.1,
        y: -0.05,
        scale_x: 0.6,
        scale_y: 0.8,
        rotation: 30.0,
        crop: [0.1, 0.0, 0.2, 0.05],
    };
    let (m0, m1, _) = canvas_to_picture(&t, SIZE, Fit::Contain, &transform).unwrap();
    let place = crate::gpu::layer_placement(
        crate::gpu::fit_rect((40, 20), SIZE, Fit::Contain),
        SIZE,
        &transform,
    );
    // The vertex stage's sums, forwards: c -> canvas; the rows take it back.
    for c in [[0.0, 0.0], [1.0, 0.0], [0.3, 0.7], [1.0, 1.0]] {
        let [rx0, ry0, rx1, ry1] = place.rect;
        let n0 = [rx0 + (rx1 - rx0) * c[0], ry0 + (ry1 - ry0) * c[1]];
        let [[a, b, tx, _], [cc, d, ty, _]] = place.xf;
        let ndc = [a * n0[0] + b * n0[1] + tx, cc * n0[0] + d * n0[1] + ty];
        let cu = [(ndc[0] + 1.0) * 0.5, (1.0 - ndc[1]) * 0.5];
        let back = [
            m0[0] * cu[0] + m0[1] * cu[1] + m0[2],
            m1[0] * cu[0] + m1[1] * cu[1] + m1[2],
        ];
        assert!(
            (back[0] - c[0]).abs() < 1e-4 && (back[1] - c[1]).abs() < 1e-4,
            "{c:?} -> {back:?}"
        );
    }
    // A picture scaled to nothing is drawn as no matte.
    let flat = LayerTransform {
        scale_x: 0.0,
        ..Default::default()
    };
    assert!(canvas_to_picture(&t, SIZE, Fit::Stretch, &flat).is_none());
}

/// One slot drawing blended frames at two sizes in turn (the 3D stage's
/// feeds share `Slot::Stage`) keeps a scratch picture for each: nothing new
/// is made after the first two.
#[test]
fn a_slot_drawing_two_sizes_keeps_a_scratch_for_each() {
    let Some(gpu) = gpu() else { return };
    let under = solid(&gpu, [100, 100, 100, 255]);
    let top = solid(&gpu, [200, 50, 50, 255]);
    let screen = blended(BlendMode::Screen);
    let pipeline = gpu.compositor.pipeline(&gpu.device, EIGHT);
    for round in 0..4 {
        for size in [(64, 48), (32, 18)] {
            let target = target_of(&gpu, EIGHT, size);
            let view = target.create_view(&Default::default());
            let groups = [DrawGroup {
                layers: vec![layer(&under, 1.0, &PLAIN), layer(&top, 1.0, &screen)],
                geometry: Geometry {
                    canvas: size,
                    ..geometry()
                },
            }];
            let cmd = gpu.composite(&pipeline, Slot::Stage, &view, &groups, None);
            read(&gpu, &target, vec![cmd]);
        }
        assert_eq!(gpu.compositor.mix.scratches_made(), 2, "round {round}");
    }
}

/// A show with a blended or masked cue has its pipelines made ahead of its
/// first frame, for every format the compositor draws in (on a thread of
/// the app's), so no output compiles them mid-show.
#[test]
fn the_pipelines_are_warmed_before_the_first_blended_frame() {
    let Some(gpu) = gpu() else { return };
    let mut show = crate::show::Show::default();
    let cue = show.make_cue(crate::show::CueType::Image, None, 0);
    show.cues.push(cue);
    assert!(!show_mixes(&show));
    show.cues[0].kind.media_mut().unwrap().blend = BlendMode::Multiply;
    assert!(show_mixes(&show));
    // Two windows' formats.
    let _ = gpu.compositor.pipeline(&gpu.device, EIGHT);
    let _ = gpu.compositor.pipeline(&gpu.device, SIXTEEN);
    assert_eq!(gpu.compositor.mix.made().0, 0);
    assert!(gpu.compositor.mix.needs_warming());
    let g = gpu.clone();
    std::thread::spawn(move || g.compositor.mix.warm())
        .join()
        .unwrap();
    assert_eq!(
        gpu.compositor.mix.made().0,
        6,
        "over, read and blit at each"
    );
    assert!(!gpu.compositor.mix.needs_warming());
    // The first blended frame makes none.
    let under = solid(&gpu, [100, 100, 100, 255]);
    let top = solid(&gpu, [200, 50, 50, 255]);
    let mix = blended(BlendMode::Multiply);
    draw(
        &gpu,
        EIGHT,
        vec![layer(&under, 1.0, &PLAIN), layer(&top, 1.0, &mix)],
    );
    assert_eq!(gpu.compositor.mix.made().0, 6);
}

/// A blended preview being resized (a new size each frame) keeps at most
/// two sizes of scratch pictures, never one for each size it went through.
#[test]
fn a_resized_blended_preview_keeps_at_most_two_scratch_sizes() {
    let Some(gpu) = gpu() else { return };
    let under = solid(&gpu, [100, 100, 100, 255]);
    let top = solid(&gpu, [200, 50, 50, 255]);
    let screen = blended(BlendMode::Screen);
    let pipeline = gpu.compositor.pipeline(&gpu.device, EIGHT);
    for n in 0..50u32 {
        let size = (16 + n, 9 + n / 2);
        let target = target_of(&gpu, EIGHT, size);
        let view = target.create_view(&Default::default());
        let groups = [DrawGroup {
            layers: vec![layer(&under, 1.0, &PLAIN), layer(&top, 1.0, &screen)],
            geometry: Geometry {
                canvas: size,
                ..geometry()
            },
        }];
        let cmd = gpu.composite(&pipeline, Slot::Preview, &view, &groups, None);
        read(&gpu, &target, vec![cmd]);
        assert!(
            gpu.compositor.mix.made().1 <= 2,
            "at {n}: {:?}",
            gpu.compositor.mix.made()
        );
    }
    assert_eq!(gpu.compositor.mix.scratches_made(), 50, "each size drew");
}
