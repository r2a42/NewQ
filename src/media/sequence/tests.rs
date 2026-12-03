use super::*;

fn names(v: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn run(prefix: &str, w: usize, from: u32, to: u32, suffix: &str) -> Vec<String> {
    (from..=to)
        .map(|n| format!("{prefix}{n:0w$}{suffix}"))
        .collect()
}

#[test]
fn a_padded_run_is_found_from_any_of_its_frames() {
    let list = run("shot_", 4, 1, 120, ".png");
    let f = detect_among(Path::new("/r/shot_0050.png"), &list).unwrap();
    assert_eq!(f.file, Path::new("/r/shot_%04d.png"));
    assert_eq!((f.start, f.count), (1, 120));
    assert_eq!(f.pattern.width, 4);
    assert!(f.gap_words().is_none());
    assert_eq!(f.pattern.frame_name(7), "shot_0007.png");
    assert_eq!(f.pattern.shown(), "shot_####.png");
}

#[test]
fn numbers_without_padding_make_a_d_pattern() {
    let list = run("f", 0, 8, 12, ".tif");
    let f = detect_among(Path::new("/r/f9.tif"), &list).unwrap();
    assert_eq!(f.file, Path::new("/r/f%d.tif"));
    assert_eq!((f.start, f.count), (8, 5));
    assert_eq!(f.pattern.frame_name(10), "f10.tif");
    // A padded name is not one of an unpadded pattern.
    assert_eq!(f.pattern.number_of("f09.tif"), None);
}

#[test]
fn a_number_past_the_padding_belongs_to_the_padded_run() {
    let mut list = run("s.", 4, 990, 999, ".png");
    list.extend(run("s.", 4, 1000, 9999, ".png"));
    list.extend(run("s.", 4, 10000, 10004, ".png"));
    let list = names(&list.iter().map(String::as_str).collect::<Vec<_>>());
    let from_padded = detect_among(Path::new("/x/s.0995.png"), &list).unwrap();
    let from_wide = detect_among(Path::new("/x/s.10002.png"), &list).unwrap();
    for f in [&from_padded, &from_wide] {
        assert_eq!(f.file, Path::new("/x/s.%04d.png"));
        assert_eq!((f.start, f.count), (990, 10004 - 990 + 1));
    }
}

#[test]
fn gaps_are_said_in_words_and_the_run_holding_the_pick_is_taken() {
    let mut list = run("shot_", 4, 1, 120, ".png");
    list.extend(run("shot_", 4, 125, 200, ".png"));
    list.extend(run("shot_", 4, 202, 210, ".png"));
    let f = detect_among(Path::new("/r/shot_0001.png"), &list).unwrap();
    assert_eq!((f.start, f.count), (1, 120));
    assert_eq!(f.gaps(), vec![(121, 124), (201, 201)]);
    assert_eq!(f.left_out(), 76 + 9);
    assert_eq!(
        f.gap_words().unwrap(),
        "5 frames are missing (0121 to 0124, 0201). It plays the unbroken run 0001 to 0120 \
         (120 frames); 85 frames past a gap are left out."
    );
    // Picked past the gap: that run.
    let g = detect_among(Path::new("/r/shot_0150.png"), &list).unwrap();
    assert_eq!((g.start, g.count), (125, 76));
    // A folder: the longest run.
    let h = detect_in_folder_among(Path::new("/r"), &list).unwrap();
    assert_eq!((h.start, h.count), (1, 120));
}

#[test]
fn other_extensions_and_other_names_are_not_frames_of_it() {
    let mut list = run("shot_", 4, 1, 10, ".png");
    list.extend(run("shot_", 4, 11, 20, ".jpg"));
    list.extend(run("other_", 4, 1, 50, ".png"));
    list.push("shot_0011.png.bak".into());
    let list = names(&list.iter().map(String::as_str).collect::<Vec<_>>());
    let f = detect_among(Path::new("/r/shot_0003.png"), &list).unwrap();
    assert_eq!((f.start, f.count), (1, 10));
    assert_eq!(f.numbers.len(), 10);
    let j = detect_among(Path::new("/r/shot_0015.jpg"), &list).unwrap();
    assert_eq!(j.file, Path::new("/r/shot_%04d.jpg"));
    assert_eq!((j.start, j.count), (11, 10));
    // The folder's sequence is the one with the most frames.
    let d = detect_in_folder_among(Path::new("/r"), &list).unwrap();
    assert_eq!(d.file, Path::new("/r/other_%04d.png"));
}

#[test]
fn a_single_file_or_a_film_is_not_a_sequence() {
    assert!(detect_among(Path::new("/r/logo_01.png"), &names(&["logo_01.png"])).is_none());
    assert!(detect_among(Path::new("/r/logo.png"), &names(&["logo.png"])).is_none());
    let films = names(&["take_01.mp4", "take_02.mp4"]);
    assert!(detect_among(Path::new("/r/take_01.mp4"), &films).is_none());
    assert!(detect_in_folder_among(Path::new("/r"), &names(&["a.png", "b.png"])).is_none());
}

#[test]
fn numbers_in_the_folder_name_are_not_the_frame_number() {
    let list = run("render_v", 0, 1, 3, ".png");
    let f = detect_among(Path::new("/shows/2026_12/take_3/render_v2.png"), &list).unwrap();
    assert_eq!(
        f.file,
        Path::new("/shows/2026_12/take_3/render_v%d.png"),
        "the folder's numbers are left as they are"
    );
    assert_eq!((f.start, f.count), (1, 3));
    // The last number in a name is the frame's.
    let list = run("cam2_take7_", 3, 1, 4, ".png");
    let f = detect_among(Path::new("/r/cam2_take7_002.png"), &list).unwrap();
    assert_eq!(f.pattern.prefix, "cam2_take7_");
}

#[test]
fn a_percent_in_a_name_or_a_folder_is_doubled_for_ffmpeg() {
    let list = run("50%_", 2, 1, 3, ".png");
    let f = detect_among(Path::new("/r/50%_02.png"), &list).unwrap();
    assert_eq!(f.file, Path::new("/r/50%%_%02d.png"));
    let p = pattern_of(&f.file).unwrap();
    assert_eq!(p.frame_name(3), "50%_03.png");
    assert_eq!(frame_path(&f.file, 1).unwrap(), Path::new("/r/50%_01.png"));
    assert_eq!(
        ffmpeg_path(Path::new("/media/100%/shot_%04d.png")).unwrap(),
        Path::new("/media/100%%/shot_%04d.png")
    );
    assert_eq!(
        ffmpeg_path(Path::new("/media/plain/shot_%04d.png")).unwrap(),
        Path::new("/media/plain/shot_%04d.png")
    );
    // A % in a name that isn't text: refused in words, never mangled.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let odd = std::ffi::OsStr::from_bytes(b"/media/50%\xff");
        let file = Path::new(odd).join("shot_%04d.png");
        let why = ffmpeg_path(&file).unwrap_err();
        assert!(why.contains("rename the folder"), "{why}");
        // Without a %, it is given as it is.
        let plain = Path::new(std::ffi::OsStr::from_bytes(b"/media/x\xff")).join("s_%d.png");
        assert_eq!(ffmpeg_path(&plain).unwrap(), plain);
    }
}

#[test]
fn patterns_read_back_as_written() {
    for name in ["shot_%04d.png", "f%d.tif", "a%%b_%03d.dpx", "%05d.jpg"] {
        let p = Pattern::parse(name).unwrap();
        assert_eq!(p.name(), name);
    }
    assert!(Pattern::parse("plain.png").is_none());
    assert!(Pattern::parse("two_%d_%d.png").is_none());
    assert!(Pattern::parse("bad_%x.png").is_none());
    assert!(looks_like_pattern(Path::new("/a/shot_%04d.png")));
    assert!(!looks_like_pattern(Path::new("/a/shot_0001.png")));
}

#[test]
fn the_frames_and_ffmpegs_options_follow_the_sequence() {
    let seq = ImageSequence {
        start: 9,
        count: 3,
        fps: 24.0,
    };
    let file = Path::new("/r/s_%03d.png");
    assert_eq!(
        frame_paths(file, &seq),
        vec![
            PathBuf::from("/r/s_009.png"),
            PathBuf::from("/r/s_010.png"),
            PathBuf::from("/r/s_011.png")
        ]
    );
    assert_eq!(
        input_args(&seq).join(" "),
        "-f image2 -pattern_type sequence -framerate 24.000000 -start_number 9 \
         -start_number_range 1"
    );
    assert!((seq.duration() - 0.125).abs() < 1e-12);
}

#[test]
fn a_sequence_from_a_file_is_made_safe_before_it_is_used() {
    let wild = ImageSequence {
        start: u32::MAX - 2,
        count: u32::MAX,
        fps: f64::NAN,
    };
    let s = wild.safe();
    assert!(s.count <= MAX_FRAMES);
    // FFmpeg's `-start_number` is a signed 32-bit number.
    assert!(u64::from(s.start) + u64::from(s.count) <= i32::MAX as u64);
    assert_eq!(s.fps, DEFAULT_FPS);
    for (fps, want) in [
        (0.0, DEFAULT_FPS),
        (-5.0, DEFAULT_FPS),
        (f64::INFINITY, DEFAULT_FPS),
        (0.5, MIN_FPS),
        (1000.0, MAX_FPS),
        (29.97, 29.97),
    ] {
        let s = ImageSequence {
            start: 0,
            count: 0,
            fps,
        }
        .safe();
        assert_eq!(s.fps, want, "{fps}");
        assert_eq!(s.count, 1);
    }
    // A huge count lists no more than the cap.
    let many = ImageSequence {
        start: 0,
        count: u32::MAX,
        fps: 25.0,
    };
    assert_eq!(
        frame_paths(Path::new("/r/f_%d.png"), &many).len(),
        MAX_FRAMES as usize
    );
}

#[test]
fn missing_frames_are_found_from_one_listing() {
    let seq = ImageSequence {
        start: 1,
        count: 10,
        fps: 25.0,
    };
    let mut list = run("s_", 2, 1, 10, ".png");
    list.retain(|n| n != "s_04.png" && n != "s_07.png");
    assert_eq!(
        missing_among(Path::new("/r/s_%02d.png"), &seq, &list, 10),
        vec![4, 7]
    );
    assert_eq!(
        missing_among(Path::new("/r/s_%02d.png"), &seq, &list, 1),
        vec![4]
    );
}

#[test]
fn a_folder_is_listed_again_only_when_it_changes() {
    let dir = std::env::temp_dir().join(format!("newq_seq_listing_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for n in 1..=5 {
        std::fs::write(dir.join(format!("f_{n:03}.png")), b"x").unwrap();
    }
    let file = dir.join("f_%03d.png");
    let seq = ImageSequence {
        start: 1,
        count: 5,
        fps: 25.0,
    };
    let mut l = Listing::default();
    assert!(l.all_there(&file, &seq));
    let first = l.names(&dir);
    // Unchanged: the same listing, not a new one.
    assert!(std::sync::Arc::ptr_eq(&first, &l.names(&dir)));
    let before = std::fs::metadata(&dir).unwrap().modified().unwrap();
    std::fs::remove_file(dir.join("f_003.png")).unwrap();
    // A folder's time can be coarse (a second, two on FAT): touch the folder
    // until its time shows a change (a condition, not a wait for a time).
    let mut n = 0;
    while std::fs::metadata(&dir).unwrap().modified().unwrap() == before {
        let t = dir.join(format!(".touch{n}"));
        std::fs::write(&t, b"").unwrap();
        std::fs::remove_file(&t).unwrap();
        n += 1;
        std::thread::yield_now();
    }
    assert!(!l.all_there(&file, &seq), "the removed frame is seen");
    assert_eq!(l.names(&dir).len(), 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rescanning_finds_the_sequence_as_it_stands() {
    let dir = std::env::temp_dir().join(format!("newq_seq_rescan_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for n in [3, 4, 5, 6, 9, 10] {
        std::fs::write(dir.join(format!("p{n:02}.png")), b"x").unwrap();
    }
    let f = rescan(&dir.join("p%02d.png")).unwrap();
    assert_eq!((f.start, f.count), (3, 4));
    assert_eq!(f.gaps(), vec![(7, 8)]);
    assert!(rescan(&dir.join("q%02d.png")).is_none());
    let found = detect(&dir.join("p05.png")).unwrap();
    assert_eq!(found.file, dir.join("p%02d.png"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn summary_and_rate_words() {
    let seq = ImageSequence {
        start: 1,
        count: 2400,
        fps: 25.0,
    };
    assert_eq!(
        summary(Path::new("/r/shot_%04d.png"), &seq),
        "shot_####.png: 2400 frames (0001 to 2400) at 25 a second, 1:36.0"
    );
    assert_eq!(fps_words(29.97), "29.97");
    assert_eq!(fps_words(24.0), "24");
}

#[test]
fn a_folder_short_of_frames_is_listed_again_though_its_time_says_it_is_unchanged() {
    // A folder's time can be a second or two coarse: a frame written in the
    // same second as the last listing doesn't change it.
    let dir = std::env::temp_dir().join(format!("newq_seq_coarse_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for n in 1..=3 {
        std::fs::write(dir.join(format!("c_{n:02}.png")), b"x").unwrap();
    }
    let file = dir.join("c_%02d.png");
    let seq = ImageSequence {
        start: 1,
        count: 4,
        fps: 25.0,
    };
    let mut l = Listing::default();
    assert!(!l.all_there(&file, &seq));
    // Frame 4 written, and the folder's time put back as it was.
    let before = std::fs::metadata(&dir).unwrap().modified().unwrap();
    std::fs::write(dir.join("c_04.png"), b"x").unwrap();
    std::fs::File::open(&dir)
        .and_then(|f| f.set_modified(before))
        .ok();
    if std::fs::metadata(&dir).unwrap().modified().unwrap() == before {
        // Within the time the listing is trusted: still short.
        assert!(!l.all_there(&file, &seq));
        // Once it is older: listed again.
        l.age();
        assert!(l.all_there(&file, &seq));
        assert_eq!(l.on_disk(&file, &seq).frames, 4);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
