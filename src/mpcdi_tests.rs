//! The MPCDI reader against files made here (`write_file`, which other
//! tests use too): what is written is what is read, every way a file can be
//! wrong is said in words, and the bake puts known pixels where the warp
//! says.

use super::*;
use std::io::Write;
use std::path::PathBuf;

/// One region of a file written for a test.
#[derive(Clone)]
pub(crate) struct TestRegion {
    pub buffer: String,
    pub id: String,
    pub resolution: (u32, u32),
    pub rect: [f32; 4],
    /// The warp's samples, rows from the top (written bottom up, as PFM).
    pub warp: Grid<[f32; 3]>,
    /// The blend, 8 bits, and its `gammaEmbedded` (None: not written).
    pub alpha: Option<(Grid<u8>, Option<f32>)>,
    pub beta: Option<Grid<u8>>,
    /// Extra XML inside the region element (a frustum, a frame).
    pub inside: String,
}

impl TestRegion {
    /// A region of `size` pixels whose warp is a `w` × `h` grid of `place`
    /// (as a function of the projector's place, 0..1).
    pub fn new(
        id: &str,
        resolution: (u32, u32),
        grid: (u32, u32),
        place: impl Fn(f32, f32) -> [f32; 3],
    ) -> TestRegion {
        let (w, h) = grid;
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                data.push(place(x as f32 / (w - 1) as f32, y as f32 / (h - 1) as f32));
            }
        }
        TestRegion {
            buffer: "buffer".into(),
            id: id.into(),
            resolution,
            rect: [0.0, 0.0, 1.0, 1.0],
            warp: Grid { size: grid, data },
            alpha: None,
            beta: None,
            inside: String::new(),
        }
    }
}

/// A PFM picture of `g` (three floats a pixel, little-endian, rows bottom up).
pub(crate) fn pfm_bytes(g: &Grid<[f32; 3]>) -> Vec<u8> {
    let (w, h) = g.size;
    let mut out = format!("PF\n{w} {h}\n-1.0\n").into_bytes();
    for y in (0..h).rev() {
        for x in 0..w {
            for v in g.at(x, y) {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    out
}

/// An 8-bit grey PNG of `g`.
pub(crate) fn png_bytes(g: &Grid<u8>) -> Vec<u8> {
    let img = image::GrayImage::from_raw(g.size.0, g.size.1, g.data.clone()).unwrap();
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

/// The `mpcdi.xml` for `regions`.
pub(crate) fn xml(profile: &str, regions: &[TestRegion]) -> String {
    let mut buffers: Vec<String> = Vec::new();
    for r in regions {
        if !buffers.contains(&r.buffer) {
            buffers.push(r.buffer.clone());
        }
    }
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<MPCDI profile=\"{profile}\" geometry=\"1\" \
         version=\"2.0\">\n<display>\n"
    );
    for b in &buffers {
        s += &format!("<buffer id=\"{b}\" Xresolution=\"1920\" Yresolution=\"1080\">\n");
        for r in regions.iter().filter(|r| &r.buffer == b) {
            s += &format!(
                "<region id=\"{}\" Xresolution=\"{}\" Yresolution=\"{}\" x=\"{}\" y=\"{}\" \
                 xsize=\"{}\" ysize=\"{}\">{}</region>\n",
                r.id,
                r.resolution.0,
                r.resolution.1,
                r.rect[0],
                r.rect[1],
                r.rect[2],
                r.rect[3],
                r.inside
            );
        }
        s += "</buffer>\n";
    }
    s += "</display>\n<files>\n";
    for r in regions {
        s += &format!(
            "<fileset region=\"{0}\">\n<geometryWarpFile><path>{0}_warp.pfm</path>\
             <interpolation>linear</interpolation></geometryWarpFile>\n",
            r.id
        );
        if let Some((_, gamma)) = &r.alpha {
            s += &format!(
                "<alphaMap><path>{}_alpha.png</path><componentDepth>1</componentDepth>\
                 <bitDepth>8</bitDepth>{}</alphaMap>\n",
                r.id,
                gamma.map_or(String::new(), |g| format!(
                    "<gammaEmbedded>{g}</gammaEmbedded>"
                ))
            );
        }
        if r.beta.is_some() {
            s += &format!(
                "<betaMap><path>{}_beta.png</path><componentDepth>1</componentDepth>\
                 <bitDepth>8</bitDepth></betaMap>\n",
                r.id
            );
        }
        s += "</fileset>\n";
    }
    s += "</files>\n</MPCDI>\n";
    s
}

/// A `.mpcdi` file at `path` with `regions` of `profile` ("2d", "a3"…).
pub(crate) fn write_file(path: &Path, profile: &str, regions: &[TestRegion]) {
    write_parts(path, &xml(profile, regions), regions);
}

/// The same with `mpcdi.xml` given.
pub(crate) fn write_parts(path: &Path, xml: &str, regions: &[TestRegion]) {
    let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    z.start_file("mpcdi.xml", opts).unwrap();
    z.write_all(xml.as_bytes()).unwrap();
    for r in regions {
        z.start_file(format!("{}_warp.pfm", r.id), opts).unwrap();
        z.write_all(&pfm_bytes(&r.warp)).unwrap();
        if let Some((a, _)) = &r.alpha {
            z.start_file(format!("{}_alpha.png", r.id), opts).unwrap();
            z.write_all(&png_bytes(a)).unwrap();
        }
        if let Some(b) = &r.beta {
            z.start_file(format!("{}_beta.png", r.id), opts).unwrap();
            z.write_all(&png_bytes(b)).unwrap();
        }
    }
    z.finish().unwrap();
}

/// A folder of its own for a test's files.
pub(crate) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("newq-mpcdi-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A ramp from 0 at the left to 255 at the right.
fn ramp(size: (u32, u32)) -> Grid<u8> {
    let mut data = Vec::new();
    for _ in 0..size.1 {
        for x in 0..size.0 {
            data.push((x * 255 / (size.0 - 1)) as u8);
        }
    }
    Grid { size, data }
}

fn flat(size: (u32, u32), v: u8) -> Grid<u8> {
    Grid {
        size,
        data: vec![v; (size.0 * size.1) as usize],
    }
}

#[test]
fn what_is_written_is_read_two_regions_their_warps_blends_and_black_levels() {
    let dir = scratch("roundtrip");
    let path = dir.join("two.mpcdi");
    let mut left = TestRegion::new("left", (1920, 1080), (5, 4), |u, v| [u * 0.55, v, 0.0]);
    left.rect = [0.0, 0.0, 0.55, 1.0];
    left.alpha = Some((ramp((16, 9)), Some(2.2)));
    left.beta = Some(flat((16, 9), 4));
    let mut right = TestRegion::new("right", (1280, 800), (3, 3), |u, v| {
        [0.45 + u * 0.55, v, 0.0]
    });
    right.rect = [0.45, 0.0, 0.55, 1.0];
    write_file(&path, "2d", &[left.clone(), right.clone()]);

    let layout = read_layout(&path).unwrap();
    assert_eq!(layout.profile, Profile::TwoD);
    assert_eq!(layout.version, "2.0");
    assert!(layout.one_buffer());
    assert_eq!(region_list(&layout), "left, right");
    let r = layout.region("right").unwrap();
    assert_eq!(
        (r.resolution, r.rect),
        ((1280, 800), [0.45, 0.0, 0.55, 1.0])
    );

    let (_, maps) = read_regions(&path, ["left", "right", "nowhere"]).unwrap();
    let l = maps["left"].as_ref().unwrap();
    // The PFM's rows come back top first, values as written.
    assert_eq!(l.warp.size, (5, 4));
    for (got, want) in l.warp.data.iter().zip(&left.warp.data) {
        assert_eq!(*got, [want[0], want[1]]);
    }
    assert_eq!(l.alpha_gamma, 2.2);
    let a = l.alpha.as_ref().unwrap();
    assert_eq!(a.size, (16, 9));
    assert_eq!(a.data[0], 0.0);
    assert_eq!(a.data[15], 1.0);
    assert!((l.beta.as_ref().unwrap().data[3] - 4.0 / 255.0).abs() < 1e-6);
    let rr = maps["right"].as_ref().unwrap();
    assert!(rr.alpha.is_none() && rr.beta.is_none());
    assert_eq!(rr.alpha_gamma, 1.0, "no gammaEmbedded: linear");
    let missing = maps["nowhere"].as_ref().unwrap_err();
    assert!(
        missing.contains("no region nowhere") && missing.contains("left, right"),
        "{missing}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn every_way_a_file_is_wrong_is_said_in_words() {
    let dir = scratch("wrong");
    let ok = TestRegion::new("r1", (1920, 1080), (2, 2), |u, v| [u, v, 0.0]);
    let says = |name: &str, write: &dyn Fn(&Path), want: &str| {
        let path = dir.join(name);
        write(&path);
        let why = read_regions(&path, ["r1"])
            .and_then(|(_, mut m)| m.remove("r1").unwrap().map(|_| ()))
            .unwrap_err();
        assert!(
            why.contains(want),
            "{name}: \"{why}\" should say \"{want}\""
        );
        // Never a word of Rust's own.
        assert!(!why.contains("Err(") && !why.contains("Some("), "{why}");
    };
    says(
        "not-a-zip.mpcdi",
        &|p| std::fs::write(p, b"hello").unwrap(),
        "isn't an MPCDI file",
    );
    says(
        "no-xml.mpcdi",
        &|p| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
            z.start_file("other.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.finish().unwrap();
        },
        "no description",
    );
    says(
        "profile.mpcdi",
        &|p| {
            write_parts(
                p,
                &xml("4d", std::slice::from_ref(&ok)),
                std::slice::from_ref(&ok),
            )
        },
        "profile \"4d\"",
    );
    says(
        "version.mpcdi",
        &|p| {
            let x =
                xml("2d", std::slice::from_ref(&ok)).replace("version=\"2.0\"", "version=\"3.1\"");
            write_parts(p, &x, std::slice::from_ref(&ok))
        },
        "version 3.1",
    );
    says(
        "no-warp.mpcdi",
        &|p| {
            let x = xml("2d", std::slice::from_ref(&ok)).replace("r1_warp.pfm", "gone.pfm");
            write_parts(p, &x, std::slice::from_ref(&ok))
        },
        "gone.pfm is named in it but isn't in it",
    );
    says(
        "no-region.mpcdi",
        &|p| {
            let x = xml("2d", std::slice::from_ref(&ok)).replace("id=\"r1\"", "id=\"r2\"");
            write_parts(p, &x, std::slice::from_ref(&ok))
        },
        "no region r1",
    );
    says(
        "3d-no-frustum.mpcdi",
        &|p| write_file(p, "a3", std::slice::from_ref(&ok)),
        "frustum",
    );
    says(
        "bad-xml.mpcdi",
        &|p| {
            write_parts(
                p,
                "<MPCDI profile=\"2d\"><display>",
                std::slice::from_ref(&ok),
            )
        },
        "can't be read",
    );
    // A warp cut short, and one that claims a size too big to make.
    let cut = |p: &Path, body: Vec<u8>| {
        let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("mpcdi.xml", o).unwrap();
        z.write_all(xml("2d", std::slice::from_ref(&ok)).as_bytes())
            .unwrap();
        z.start_file("r1_warp.pfm", o).unwrap();
        z.write_all(&body).unwrap();
        z.finish().unwrap();
    };
    says(
        "short.mpcdi",
        &|p| {
            let mut b = pfm_bytes(&ok.warp);
            b.truncate(b.len() - 5);
            cut(p, b)
        },
        "cut short",
    );
    says(
        "huge.mpcdi",
        &|p| cut(p, b"PF\n100000 100000\n-1.0\n".to_vec()),
        "100000 × 100000, isn't one NewQ takes",
    );
    says(
        "not-pfm.mpcdi",
        &|p| cut(p, b"P6\n2 2\n255\n".to_vec()),
        "isn't a PFM picture",
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_big_endian_pfm_and_a_one_channel_one_read_too() {
    let mut be = b"PF\n2 2\n1.0\n".to_vec();
    // Bottom row first: (0,1) (1,1), then top: (0,0) (1,0).
    for v in [
        [0.0f32, 1.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
    ] {
        for f in v {
            be.extend_from_slice(&f.to_be_bytes());
        }
    }
    let g = parse_pfm(&be).unwrap();
    assert_eq!(g.data[0], [0.0, 0.0, 0.0]);
    assert_eq!(g.data[3], [1.0, 1.0, 0.0]);
    let mut one = b"Pf\n2 2\n-1.0\n".to_vec();
    for f in [3.0f32, 4.0, 1.0, 2.0] {
        one.extend_from_slice(&f.to_le_bytes());
    }
    let g = parse_pfm(&one).unwrap();
    assert_eq!(
        g.data.iter().map(|p| p[0]).collect::<Vec<_>>(),
        [1.0, 2.0, 3.0, 4.0]
    );
}

/// A region whose warp moves the content by `shift` (in its own units).
fn shifted(shift: [f32; 2]) -> RegionMaps {
    let t = TestRegion::new("r", (64, 32), (3, 3), |u, v| {
        [u + shift[0], v + shift[1], 0.0]
    });
    RegionMaps {
        profile: Profile::TwoD,
        region: Region {
            buffer: "b".into(),
            id: "r".into(),
            resolution: (64, 32),
            rect: [0.0, 0.0, 1.0, 1.0],
            frustum: None,
            frame: None,
        },
        warp: Grid {
            size: t.warp.size,
            data: t.warp.data.iter().map(|p| [p[0], p[1]]).collect(),
        },
        alpha: None,
        alpha_gamma: 1.0,
        beta: None,
    }
}

#[test]
fn the_bake_puts_each_pixel_where_the_warp_says_and_nothing_outside_the_content() {
    let maps = shifted([0.25, 0.0]);
    let map = bake(&maps, (64, 32), 2.2, Content::Buffer);
    for (x, y) in [(0u32, 0u32), (10, 5), (40, 20), (47, 31)] {
        let i = (y * 64 + x) as usize;
        let place = crate::mapped::unpack_place(map.place[i]);
        let want = [(x as f32 + 0.5) / 64.0 + 0.25, (y as f32 + 0.5) / 32.0];
        assert!(
            (place[0] - want[0]).abs() < 1e-4 && (place[1] - want[1]).abs() < 1e-4,
            "({x},{y}): {place:?} not {want:?}"
        );
        assert_eq!(
            map.how[i],
            [255, 1, 255, 255],
            "shown, whole, no black level"
        );
    }
    // Past the content's right edge: nothing (black).
    let i = (10 * 64 + 60) as usize;
    assert_eq!(map.how[i][1], 0);
    // A sample that isn't a number shows nothing around it.
    let mut holed = shifted([0.0, 0.0]);
    holed.warp = Grid {
        size: (5, 5),
        data: (0..25)
            .map(|k| [(k % 5) as f32 / 4.0, (k / 5) as f32 / 4.0])
            .collect(),
    };
    holed.warp.data[12] = [f32::NAN, f32::NAN];
    let map = bake(&holed, (64, 32), 2.2, Content::Buffer);
    assert_eq!(map.how[(16 * 64 + 32) as usize][1], 0);
    assert_eq!(map.how[0][1], 1);
}

#[test]
fn the_region_s_part_is_its_display_s_own_picture_when_it_shows_no_wider_one() {
    let mut maps = shifted([0.0, 0.0]);
    // Its part of the buffer is the right half; its warp looks there.
    maps.region.rect = [0.5, 0.0, 0.5, 1.0];
    for p in &mut maps.warp.data {
        p[0] = 0.5 + p[0] * 0.5;
    }
    let buffer = bake(&maps, (8, 8), 2.2, Content::Buffer);
    let own = bake(&maps, (8, 8), 2.2, Content::Region);
    let px = 3 * 8 + 6;
    let b = crate::mapped::unpack_place(buffer.place[px]);
    let o = crate::mapped::unpack_place(own.place[px]);
    assert!((b[0] - (0.5 + 6.5 / 16.0)).abs() < 1e-4, "{b:?}");
    assert!((o[0] - 6.5 / 8.0).abs() < 1e-4, "{o:?}");
}

#[test]
fn the_blend_is_turned_into_the_projectors_signal_and_the_black_level_kept() {
    let mut maps = shifted([0.0, 0.0]);
    // A linear-light blend of a quarter everywhere, and a black level of 10.
    maps.alpha = Some(Grid {
        size: (4, 4),
        data: vec![0.25; 16],
    });
    maps.beta = Some(Grid {
        size: (4, 4),
        data: vec![10.0 / 255.0; 16],
    });
    let map = bake(&maps, (16, 16), 2.0, Content::Buffer);
    // A quarter of the light is half the signal at gamma 2.
    assert_eq!(map.how[40][2], 128);
    // The black level is in the alpha map's gamma space too (linear here),
    // so as a signal it is (10/255)^(1/2), 50 (MPCDI: in·α·(1−β)+β, both
    // maps in the alpha map's gamma).
    let beta = ((10.0f32 / 255.0).powf(0.5) * 255.0).round() as u8;
    assert_eq!(beta, 50);
    assert_eq!(map.how[40][3], 255 - beta);
    // With its gamma embedded already (2.0 here), both as they are.
    maps.alpha_gamma = 2.0;
    let map = bake(&maps, (16, 16), 2.0, Content::Buffer);
    assert_eq!(map.how[40][2], 64);
    assert_eq!(map.how[40][3], 245);
}

#[test]
fn a_3d_place_is_seen_through_the_region_s_frustum() {
    let f = Frustum {
        yaw: 0.0,
        pitch: 0.0,
        roll: 0.0,
        left: -30.0,
        right: 30.0,
        up: 20.0,
        down: -20.0,
    };
    let frame = Frame::default();
    let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
    // Straight ahead: the middle.
    assert!(near(
        seen_from([0.0, 0.0, 5.0], &f, &frame).unwrap(),
        [0.5, 0.5]
    ));
    // 30° right: the right edge; 20° up: the top.
    let t30 = 30f32.to_radians().tan();
    let t20 = 20f32.to_radians().tan();
    assert!(near(
        seen_from([t30, 0.0, 1.0], &f, &frame).unwrap(),
        [1.0, 0.5]
    ));
    assert!(near(
        seen_from([0.0, t20, 1.0], &f, &frame).unwrap(),
        [0.5, 0.0]
    ));
    // Behind: nothing.
    assert!(seen_from([0.0, 0.0, -1.0], &f, &frame).is_none());
    // Turned 30° right, what was the right edge is the middle.
    let turned = Frustum { yaw: 30.0, ..f };
    assert!(near(
        seen_from([t30, 0.0, 1.0], &turned, &frame).unwrap(),
        [0.5, 0.5]
    ));
    // Moved: the frame's origin is where it looks from.
    let moved = Frame {
        pos: [1.0, 0.0, 0.0],
        ..frame
    };
    assert!(near(
        seen_from([1.0, 0.0, 3.0], &f, &moved).unwrap(),
        [0.5, 0.5]
    ));
}

#[test]
fn a_shader_lamp_file_is_read_through_its_frustum() {
    let dir = scratch("sl");
    let path = dir.join("sl.mpcdi");
    // Places on a wall 2 m ahead, across the frustum's ±30° and ±20°.
    let (t30, t20) = (30f32.to_radians().tan(), 20f32.to_radians().tan());
    let mut r = TestRegion::new("p1", (1920, 1080), (4, 3), |u, v| {
        [
            2.0 * t30 * (2.0 * u - 1.0),
            2.0 * t20 * (1.0 - 2.0 * v),
            2.0,
        ]
    });
    r.inside = "<frustum><yaw>0</yaw><pitch>0</pitch><roll>0</roll><leftAngle>-30</leftAngle>\
                <rightAngle>30</rightAngle><upAngle>20</upAngle><downAngle>-20</downAngle>\
                </frustum><coordinateFrame><posx>0</posx><posy>0</posy><posz>0</posz>\
                <yawx>0</yawx><yawy>1</yawy><yawz>0</yawz><pitchx>1</pitchx><pitchy>0</pitchy>\
                <pitchz>0</pitchz><rollx>0</rollx><rolly>0</rolly><rollz>1</rollz>\
                </coordinateFrame>"
        .into();
    write_file(&path, "sl", &[r]);
    let (layout, maps) = read_regions(&path, ["p1"]).unwrap();
    assert_eq!(layout.profile, Profile::ShaderLamp);
    let m = maps["p1"].as_ref().unwrap();
    // The corners of the projector see the corners of the frustum's picture.
    let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3;
    assert!(near(m.warp.data[0], [0.0, 0.0]), "{:?}", m.warp.data[0]);
    assert!(near(m.warp.data[11], [1.0, 1.0]), "{:?}", m.warp.data[11]);
    std::fs::remove_dir_all(&dir).ok();
}

/// A zip with `mpcdi.xml` and the given parts (name, bytes), as written.
fn zip_of(path: &Path, xml: &str, parts: &[(&str, Vec<u8>)]) {
    let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    z.start_file("mpcdi.xml", o).unwrap();
    z.write_all(xml.as_bytes()).unwrap();
    for (name, bytes) in parts {
        z.start_file(*name, o).unwrap();
        z.write_all(bytes).unwrap();
    }
    z.finish().unwrap();
}

/// A file whose description names its parts in another case than the zip
/// holds them (written on one system, zipped on another) is read.
#[test]
fn a_part_named_in_another_case_is_found() {
    let dir = scratch("case");
    let path = dir.join("case.mpcdi");
    let mut r = TestRegion::new("r1", (64, 36), (2, 2), |u, v| [u, v, 0.0]);
    r.alpha = Some((flat((4, 4), 200), None));
    let x = xml("2d", std::slice::from_ref(&r))
        .replace("r1_warp.pfm", "R1_Warp.PFM")
        .replace("r1_alpha.png", "./R1_ALPHA.png");
    write_parts(&path, &x, std::slice::from_ref(&r));
    let (_, maps) = read_regions(&path, ["r1"]).unwrap();
    let m = maps["r1"].as_ref().unwrap();
    assert_eq!(m.warp.data[3], [1.0, 1.0]);
    assert!((m.alpha.as_ref().unwrap().data[0] - 200.0 / 255.0).abs() < 1e-6);
    std::fs::remove_dir_all(&dir).ok();
}

/// A PFM whose header lines end in `\r\n` (written on Windows) is read
/// with its first value where it belongs; one whose single `\r` ends the
/// header with a first data byte of `\n` is read as that.
#[test]
fn a_pfm_header_ending_in_crlf_is_read_right() {
    let values = [1.5f32, 2.5, 3.5, 4.5];
    let body: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut crlf = b"Pf\r\n2 2\r\n-1.0\r\n".to_vec();
    crlf.extend_from_slice(&body);
    let g = parse_pfm(&crlf).unwrap();
    // Rows bottom up: the top row is the second written.
    assert_eq!(
        g.data.iter().map(|p| p[0]).collect::<Vec<_>>(),
        [3.5, 4.5, 1.5, 2.5]
    );
    // One `\r` alone ends it; the body's first byte happens to be `\n`.
    let first = f32::from_le_bytes([0x0A, 0, 0x80, 0x3F]);
    let mut lone = b"Pf\n2 2\n-1.0\r".to_vec();
    lone.extend_from_slice(&[0x0A, 0, 0x80, 0x3F]);
    lone.extend_from_slice(&body[4..]);
    let g = parse_pfm(&lone).unwrap();
    assert_eq!(g.data[2][0], first);
    assert_eq!(g.data[3][0], 2.5);
}

/// A 16-bit colour PNG gives its first (red) channel, as an 8-bit one does,
/// not a weighted grey.
#[test]
fn a_16_bit_colour_png_gives_its_first_channel() {
    let (w, h) = (3u32, 2u32);
    let rgb: Vec<u16> = (0..w * h)
        .flat_map(|i| [(i as u16 + 1) * 10_000, 60_000, 0])
        .collect();
    let img = image::ImageBuffer::<image::Rgb<u16>, _>::from_raw(w, h, rgb).unwrap();
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb16(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let g = decode_png(&png).unwrap();
    for (i, v) in g.data.iter().enumerate() {
        let want = (i as f32 + 1.0) * 10_000.0 / 65535.0;
        assert!((v - want).abs() < 1e-6, "pixel {i}: {v}, not {want}");
    }
    // And 16-bit RGBA the same.
    let rgba: Vec<u16> = (0..w * h)
        .flat_map(|i| [(i as u16 + 1) * 10_000, 0, 60_000, 65535])
        .collect();
    let img = image::ImageBuffer::<image::Rgba<u16>, _>::from_raw(w, h, rgba).unwrap();
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba16(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let g = decode_png(&png).unwrap();
    assert!(
        (g.data[5] - 60_000.0 / 65535.0).abs() < 1e-6,
        "{:?}",
        g.data
    );
}

/// The CRC of a PNG chunk (its type and data).
fn crc32(bytes: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for b in bytes {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// A small real PNG whose header claims `w` × `h`.
fn png_claiming(w: u32, h: u32) -> Vec<u8> {
    let mut png = png_bytes(&flat((2, 2), 9));
    // The IHDR chunk: length (4), type (4), data (13: width, height, …), CRC.
    png[16..20].copy_from_slice(&w.to_be_bytes());
    png[20..24].copy_from_slice(&h.to_be_bytes());
    let crc = crc32(&png[12..29]);
    png[29..33].copy_from_slice(&crc.to_be_bytes());
    png
}

/// A file whose maps claim sizes too big to make are refused from their
/// headers (nothing that big is made): over 10 million pixels, a warp or a
/// blend.
#[test]
fn maps_claiming_more_than_ten_million_pixels_are_refused_from_the_header() {
    let dir = scratch("huge");
    let ok = TestRegion::new("r1", (1920, 1080), (2, 2), |u, v| [u, v, 0.0]);
    let refused = |name: &str, x: &str, parts: Vec<(&str, Vec<u8>)>, want: &str| {
        let path = dir.join(name);
        zip_of(&path, x, &parts);
        let why = read_regions(&path, ["r1"])
            .and_then(|(_, mut m)| m.remove("r1").unwrap().map(|_| ()))
            .unwrap_err();
        assert!(
            why.contains(want),
            "{name}: \"{why}\" should say \"{want}\""
        );
    };
    let plain = xml("2d", std::slice::from_ref(&ok));
    // 3200 × 3200 is 10.24 million: a header with no body after it.
    refused(
        "warp.mpcdi",
        &plain,
        vec![("r1_warp.pfm", b"PF\n3200 3200\n-1.0\n".to_vec())],
        "3200 × 3200, isn't one NewQ takes",
    );
    let mut with_alpha = ok.clone();
    with_alpha.alpha = Some((flat((2, 2), 1), None));
    refused(
        "alpha.mpcdi",
        &xml("2d", std::slice::from_ref(&with_alpha)),
        vec![
            ("r1_warp.pfm", pfm_bytes(&ok.warp)),
            ("r1_alpha.png", png_claiming(4000, 3000)),
        ],
        "4000 × 3000, isn't one NewQ takes",
    );
    // A 4K per-pixel map is still taken (its header alone here: cut short).
    refused(
        "4k.mpcdi",
        &plain,
        vec![("r1_warp.pfm", b"PF\n3840 2160\n-1.0\n".to_vec())],
        "cut short",
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The maps a file keeps are counted together: a region that would take
/// more than the room left is refused in words, the others read.
#[test]
fn a_files_maps_together_are_kept_within_its_room() {
    let dir = scratch("room");
    let path = dir.join("room.mpcdi");
    let mut a = TestRegion::new("a", (64, 36), (8, 8), |u, v| [u, v, 0.0]);
    a.alpha = Some((flat((16, 16), 3), None));
    let b = TestRegion::new("b", (64, 36), (8, 8), |u, v| [u, v, 0.0]);
    write_file(&path, "2d", &[a, b]);
    // Region a: 64 warp samples of 8 bytes and 256 blend pixels of 4.
    let one = 64 * 8 + 256 * 4;
    let (_, maps) = read_regions_within(&path, ["a", "b"], one + 100).unwrap();
    assert!(maps["a"].is_ok());
    let why = maps["b"].as_ref().unwrap_err();
    assert!(why.contains("more than NewQ keeps of one file"), "{why}");
    let (_, maps) = read_regions_within(&path, ["a", "b"], one + 64 * 8).unwrap();
    assert!(maps["a"].is_ok() && maps["b"].is_ok());
    // The room the app gives: well under what a machine has.
    const { assert!(MAX_KEPT <= 256 << 20 && MAX_PIXELS <= 10_000_000) };
    std::fs::remove_dir_all(&dir).ok();
}

/// A description with hundreds of regions is refused (reading it is never
/// slow), and the regions named in a sentence are a few, each short.
#[test]
fn a_file_of_too_many_regions_is_refused_and_the_list_of_them_is_short() {
    let head = "<MPCDI profile=\"2d\" version=\"2.0\"><display><buffer id=\"b\">";
    let tail = "</buffer></display></MPCDI>";
    let many: String = (0..300)
        .map(|i| format!("<region id=\"r{i}\" xResolution=\"10\" yResolution=\"10\"/>"))
        .collect();
    let why = parse_layout(&format!("{head}{many}{tail}")).unwrap_err();
    assert!(why.contains("too many regions"), "{why}");
    let long: String = (0..200)
        .map(|i| {
            format!(
                "<region id=\"a-projector-with-a-very-long-name-indeed-{i}-{}\" \
                 xResolution=\"10\" yResolution=\"10\"/>",
                "é".repeat(60)
            )
        })
        .collect();
    let layout = parse_layout(&format!("{head}{long}{tail}")).unwrap();
    let list = region_list(&layout);
    assert!(list.chars().count() < 600, "{} chars: {list}", list.len());
    assert!(list.contains("192 more"), "{list}");
}
