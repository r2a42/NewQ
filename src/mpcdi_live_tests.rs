//! The displays' MPCDI files as the app keeps them, without a graphics card:
//! read on a thread through `locate` (a follower's copy arriving late),
//! what is wrong said on the row, read again when changed on disk, baked
//! per window size and given back as the display's own when it can't be.

use super::*;
use crate::mpcdi::tests::{TestRegion, scratch, write_file};
use crate::show::MpcdiRef;
use std::sync::atomic::{AtomicBool, Ordering};

/// Passes of `live` until `done` says so (each pass looks after the reads
/// and bakes), failing at once on a `Failed` status (no test here waits
/// for one through this).
fn until(
    live: &mut MpcdiLive,
    show: &Show,
    wants: &[Want],
    what: &str,
    done: impl Fn(&MpcdiLive) -> bool,
) {
    let start = Instant::now();
    loop {
        live.look_after(show, wants);
        if done(live) {
            return;
        }
        if let Some(s) = live
            .status
            .values()
            .find(|s| matches!(s, Status::Failed(_)))
        {
            panic!("waiting for {what}: {s:?}");
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "gave up waiting for {what}: {:?}",
            live.status
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn one_region_file(path: &Path) {
    let r = TestRegion::new("proj1", (64, 36), (5, 5), |u, v| [u, v, 0.0]);
    write_file(path, "2d", &[r]);
}

fn show_with(path: &Path, region: &str) -> (Show, OutputId) {
    let mut show = Show::default();
    let id = show.outputs[0].id;
    show.outputs[0].mpcdi = Some(MpcdiRef::new(path.to_path_buf(), region.into()));
    (show, id)
}

fn want(display: OutputId, size: (u32, u32)) -> Want {
    Want {
        display,
        size,
        gamma: 2.2,
        content: Content::Region,
        feed: display,
    }
}

fn here(p: &Path) -> Found {
    if p.is_file() {
        Found::Here(p.to_path_buf())
    } else {
        Found::Missing
    }
}

static ARRIVED: AtomicBool = AtomicBool::new(false);

/// A follower's store: the file is on its way until `ARRIVED`.
fn follower(p: &Path) -> Found {
    if ARRIVED.load(Ordering::SeqCst) {
        here(p)
    } else {
        Found::Arriving
    }
}

/// A follower without the file yet says so and bakes nothing (the display
/// shows its own warp); once its copy is whole it is read and baked.
#[test]
fn a_followers_file_is_read_once_it_has_come_and_its_own_warp_is_used_till_then() {
    let dir = scratch("live-follower");
    let file = dir.join("wall.mpcdi");
    one_region_file(&file);
    let (show, id) = show_with(&file, "proj1");
    let mut live = MpcdiLive {
        locate: follower,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(id, (32, 18))];
    until(&mut live, &show, &wants, "arriving", |l| {
        l.status.get(&id) == Some(&Status::Arriving)
    });
    let words = live.status[&id].words("wall.mpcdi", "proj1");
    assert!(words.contains("still on its way"), "{words}");
    assert!(words.contains("own corner pin"), "{words}");
    assert!(live.bakes.is_empty(), "nothing baked: its own warp");
    ARRIVED.store(true, Ordering::SeqCst);
    until(&mut live, &show, &wants, "read and baked", |l| {
        matches!(l.status.get(&id), Some(Status::Read { .. }))
            && l.bakes.get(&id).is_some_and(|b| b.done.is_some())
    });
    assert_eq!(
        live.regions[&file],
        vec![("proj1".to_string(), "proj1".to_string())]
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Every way it can't be used is said on the row in words, never a panic:
/// not there, not a zip, no such region.
#[test]
fn a_broken_or_missing_file_or_region_says_what_is_wrong_on_the_row() {
    let dir = scratch("live-broken");
    let gone = dir.join("gone.mpcdi");
    let junk = dir.join("junk.mpcdi");
    std::fs::write(&junk, b"not a zip at all").unwrap();
    let good = dir.join("good.mpcdi");
    one_region_file(&good);
    let mut show = Show::default();
    let a = show.outputs[0].id;
    let b = show.add_display();
    let c = show.add_display();
    show.outputs[0].mpcdi = Some(MpcdiRef::new(gone.clone(), "x".into()));
    show.outputs[1].mpcdi = Some(MpcdiRef::new(junk.clone(), "x".into()));
    show.outputs[2].mpcdi = Some(MpcdiRef::new(good.clone(), "nope".into()));
    let mut live = MpcdiLive {
        locate: here,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(a, (8, 8)), want(b, (8, 8)), want(c, (8, 8))];
    // (Failures are what is waited for here: each is said, then stays.)
    let start = Instant::now();
    while ![a, b, c]
        .iter()
        .all(|d| live.status.get(d).is_some_and(Status::is_failure))
    {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            live.status
        );
        std::thread::sleep(Duration::from_millis(5));
        live.look_after(&show, &wants);
    }
    assert_eq!(live.status[&a], Status::Missing);
    let words = live.status[&a].words("gone.mpcdi", "x");
    assert!(words.contains("can't be found"), "{words}");
    assert!(words.contains("Media manager"), "{words}");
    let words = live.status[&b].words("junk.mpcdi", "x");
    assert!(words.contains("isn't an MPCDI file"), "{words}");
    let words = live.status[&c].words("good.mpcdi", "nope");
    assert!(words.contains("no region nope"), "{words}");
    assert!(words.contains("proj1"), "names the regions it has: {words}");
    assert!(live.bakes.is_empty(), "none of them baked");
    // The regions of the one that reads are offered all the same.
    assert_eq!(live.regions[&good][0].0, "proj1");
    std::fs::remove_dir_all(&dir).ok();
}

/// A file written again over itself is read again (once two looks agree),
/// and its new picture baked; a new size bakes again; a file put back is
/// read once it is there.
#[test]
fn a_file_changed_on_disk_or_put_back_is_read_again_and_a_new_size_baked_again() {
    let dir = scratch("live-change");
    let file = dir.join("wall.mpcdi");
    one_region_file(&file);
    let (show, id) = show_with(&file, "proj1");
    let mut live = MpcdiLive {
        locate: here,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let small = [want(id, (16, 9))];
    until(&mut live, &show, &small, "baked", |l| {
        l.bakes.get(&id).is_some_and(|b| b.done.is_some())
    });
    let first = live.bakes[&id].done.as_ref().unwrap().0.clone();
    // Another size.
    let big = [want(id, (32, 18))];
    until(&mut live, &show, &big, "baked again", |l| {
        l.bakes[&id].done.as_ref().unwrap().0.3 == (32, 18)
    });
    // Written again, bigger.
    let r = TestRegion::new("proj1", (128, 72), (9, 9), |u, v| [u, v, 0.0]);
    write_file(&file, "2d", &[r]);
    until(&mut live, &show, &big, "read again", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                resolution: (128, 72),
                ..
            })
        ) && l.bakes[&id].done.as_ref().unwrap().0.1 > first.1
    });
    // Taken away: the last read and its picture kept, and said on the row;
    // put back: read again.
    let before = live.bakes[&id].done.as_ref().unwrap().0.clone();
    std::fs::remove_file(&file).unwrap();
    until(&mut live, &show, &big, "missing", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                kept: Some(Kept::Missing),
                ..
            })
        )
    });
    assert_eq!(live.bakes[&id].done.as_ref().unwrap().0, before, "kept");
    one_region_file(&file);
    until(&mut live, &show, &big, "back", |l| {
        matches!(l.status.get(&id), Some(Status::Read { kept: None, .. }))
            && l.bakes
                .get(&id)
                .is_some_and(|b| b.done.as_ref().is_some_and(|d| d.0.1 > before.1))
    });
    std::fs::remove_dir_all(&dir).ok();
}

/// A file that goes missing, or is written again badly, while a display
/// uses it: the last whole read and its picture stay (no drop to the
/// display's own warp mid-show), the row says so in words, each said once
/// in the log; it is read again when it changes; only removing it or
/// switching it off gives the display's own warp back.
#[test]
fn a_file_gone_or_broken_mid_show_keeps_the_last_line_up_till_it_changes() {
    let dir = scratch("live-blip");
    let file = dir.join("wall.mpcdi");
    one_region_file(&file);
    let (mut show, id) = show_with(&file, "proj1");
    let mut live = MpcdiLive {
        locate: here,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(id, (16, 9))];
    until(&mut live, &show, &wants, "baked", |l| {
        l.bakes.get(&id).is_some_and(|b| b.done.is_some())
    });
    let first = live.bakes[&id].done.as_ref().unwrap().0.clone();
    live.said.clear();
    // Written again as junk: kept, said.
    std::fs::write(&file, b"not a zip any more").unwrap();
    until(&mut live, &show, &wants, "junk seen", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                kept: Some(Kept::Unreadable(_)),
                ..
            })
        )
    });
    assert_eq!(live.bakes[&id].done.as_ref().unwrap().0, first, "kept");
    assert!(live.region_of(&show, id).is_some());
    let words = live.status[&id].words("wall.mpcdi", "proj1");
    assert!(
        words.contains("isn't an MPCDI file") && words.contains("using the last line-up read"),
        "{words}"
    );
    assert!(live.status[&id].is_failure(), "said in red");
    // Many passes: not read again till it changes, said once.
    for _ in 0..50 {
        live.look_after(&show, &wants);
        assert!(live.files[&file].loading.is_none(), "not read again");
    }
    assert_eq!(live.said.len(), 1, "{:?}", live.said);
    // Gone: still kept, said in words.
    std::fs::remove_file(&file).unwrap();
    until(&mut live, &show, &wants, "gone", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                kept: Some(Kept::Missing),
                ..
            })
        )
    });
    assert_eq!(live.bakes[&id].done.as_ref().unwrap().0, first, "kept");
    let words = live.status[&id].words("wall.mpcdi", "proj1");
    assert!(
        words.contains("wall.mpcdi is missing; using the last line-up read"),
        "{words}"
    );
    // Back, whole: read again, kept no longer.
    one_region_file(&file);
    until(&mut live, &show, &wants, "back", |l| {
        matches!(l.status.get(&id), Some(Status::Read { kept: None, .. }))
            && l.bakes[&id].done.as_ref().unwrap().0.1 > first.1
    });
    // Gone again, then switched off: its own warp (nothing baked or kept).
    std::fs::remove_file(&file).unwrap();
    until(&mut live, &show, &wants, "gone again", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                kept: Some(Kept::Missing),
                ..
            })
        )
    });
    show.outputs[0].mpcdi.as_mut().unwrap().on = false;
    live.look_after(&show, &wants);
    assert!(live.bakes.is_empty() && live.region_of(&show, id).is_none());
    // Removed: nothing of it kept at all.
    show.outputs[0].mpcdi = None;
    live.look_after(&show, &[]);
    assert!(live.files.is_empty() && live.status.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

/// A file written again whole but with the display's region broken (its
/// warp cut short): that region's last read is kept and said on the row;
/// written right again, read again.
#[test]
fn a_region_broken_in_a_new_copy_keeps_its_last_line_up() {
    use std::io::Write;
    let dir = scratch("live-region-blip");
    let file = dir.join("wall.mpcdi");
    one_region_file(&file);
    let (show, id) = show_with(&file, "proj1");
    let mut live = MpcdiLive {
        locate: here,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(id, (16, 9))];
    until(&mut live, &show, &wants, "baked", |l| {
        l.bakes.get(&id).is_some_and(|b| b.done.is_some())
    });
    let first = live.bakes[&id].done.as_ref().unwrap().0.clone();
    // The same description, its warp cut short.
    let r = TestRegion::new("proj1", (64, 36), (5, 5), |u, v| [u, v, 0.0]);
    let mut warp = crate::mpcdi::tests::pfm_bytes(&r.warp);
    warp.truncate(warp.len() - 7);
    let mut z = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    z.start_file("mpcdi.xml", o).unwrap();
    z.write_all(crate::mpcdi::tests::xml("2d", std::slice::from_ref(&r)).as_bytes())
        .unwrap();
    z.start_file("proj1_warp.pfm", o).unwrap();
    z.write_all(&warp).unwrap();
    z.finish().unwrap();
    until(&mut live, &show, &wants, "the cut copy read", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                kept: Some(Kept::Unreadable(_)),
                ..
            })
        )
    });
    let words = live.status[&id].words("wall.mpcdi", "proj1");
    assert!(
        words.contains("cut short") && words.contains("using the last line-up read"),
        "{words}"
    );
    assert!(live.region_of(&show, id).is_some(), "still its line-up");
    let start = Instant::now();
    while live.bakes[&id].done.as_ref().unwrap().0.1 == first.1 && live.busy() {
        assert!(start.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
        live.look_after(&show, &wants);
    }
    assert!(live.bakes[&id].done.is_some(), "a picture all along");
    // Not read again every pass.
    for _ in 0..30 {
        live.look_after(&show, &wants);
        assert!(live.files[&file].loading.is_none(), "not read again");
    }
    // Written right: read again, nothing kept.
    let big = TestRegion::new("proj1", (128, 72), (9, 9), |u, v| [u, v, 0.0]);
    write_file(&file, "2d", &[big]);
    until(&mut live, &show, &wants, "read right", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                kept: None,
                resolution: (128, 72),
                ..
            })
        )
    });
    std::fs::remove_dir_all(&dir).ok();
}

/// A display naming no file says so (never "Reading…" for ever).
#[test]
fn a_display_naming_no_file_says_so() {
    let (show, id) = show_with(Path::new(""), "proj1");
    let mut live = MpcdiLive::default();
    live.look_after(&show, &[want(id, (8, 8))]);
    assert_eq!(live.status.get(&id), Some(&Status::NoFile));
    let words = live.status[&id].words("", "proj1");
    assert!(words.starts_with("No MPCDI file is chosen"), "{words}");
    assert!(live.bakes.is_empty() && live.files.is_empty());
}

/// A `locate` that panics (the read's thread stops before it knows how the
/// file stood).
fn panics(_: &Path) -> Found {
    panic!("a locate that fails on purpose");
}

/// The read's thread stopping before it knew how the file stood, or a
/// thread that won't start: no made-up stamp, tried again in a while
/// (on the test's own clock), said once.
#[test]
fn a_read_that_stops_before_it_knows_or_wont_start_is_tried_again_and_said_once() {
    let (show, id) = show_with(Path::new("/nowhere/wall.mpcdi"), "proj1");
    let mut live = MpcdiLive {
        locate: panics,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(id, (8, 8))];
    let t0 = Instant::now();
    live.look_after_at(&show, &wants, t0);
    // Its thread said it stopped (the guard is made before `stood`).
    let start = Instant::now();
    while live.files.values().any(|f| f.loading.is_some()) {
        assert!(start.elapsed() < Duration::from_secs(20), "never said");
        std::thread::sleep(Duration::from_millis(5));
        live.look_after_at(&show, &wants, t0);
    }
    let e = &live.files[Path::new("/nowhere/wall.mpcdi")];
    assert_eq!(e.stood, None, "no made-up stamp");
    let first = e.retry_at.expect("a retry");
    assert!(first > t0);
    assert!(matches!(live.status[&id], Status::Failed(_)));
    // Until then, not tried again however many passes.
    for _ in 0..20 {
        live.look_after_at(&show, &wants, t0);
        assert!(live.files.values().all(|f| f.loading.is_none()));
    }
    // At the time: tried again (and stopped again), later the next time.
    live.look_after_at(&show, &wants, first);
    let start = Instant::now();
    while live.files.values().any(|f| f.loading.is_some()) {
        assert!(start.elapsed() < Duration::from_secs(20), "never said");
        std::thread::sleep(Duration::from_millis(5));
        live.look_after_at(&show, &wants, first);
    }
    let second = live.files[Path::new("/nowhere/wall.mpcdi")]
        .retry_at
        .unwrap();
    assert!(second > first, "waits longer each time");
    assert_eq!(live.said.len(), 1, "said once: {:?}", live.said);
    assert_eq!(live.wake_at(first), Some(second));

    // A thread that won't start: the same, never a made-up stamp.
    fn refuses(_: &'static str, _: Box<dyn FnOnce() + Send>) -> bool {
        false
    }
    let mut live = MpcdiLive {
        locate: here,
        spawn: refuses,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    live.look_after_at(&show, &wants, t0);
    let e = &live.files[Path::new("/nowhere/wall.mpcdi")];
    assert_eq!(e.stood, None);
    assert!(e.retry_at.is_some_and(|t| t > t0));
    for _ in 0..20 {
        live.look_after_at(&show, &wants, t0);
    }
    assert_eq!(live.said.len(), 1, "said once: {:?}", live.said);
}

static BAKE_REFUSED: AtomicBool = AtomicBool::new(true);

/// Starts threads, except bakes while `BAKE_REFUSED`.
fn refuses_bakes(name: &'static str, f: Box<dyn FnOnce() + Send>) -> bool {
    if name == "mpcdi-bake" && BAKE_REFUSED.load(Ordering::SeqCst) {
        return false;
    }
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .is_ok()
}

/// A bake whose thread wouldn't start is tried again (not failed for good
/// under a "Read" row), said once.
#[test]
fn a_bake_whose_thread_wont_start_is_tried_again() {
    let dir = scratch("live-bake-retry");
    let file = dir.join("wall.mpcdi");
    one_region_file(&file);
    let (show, id) = show_with(&file, "proj1");
    let mut live = MpcdiLive {
        locate: here,
        spawn: refuses_bakes,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(id, (16, 9))];
    let t0 = Instant::now();
    let start = Instant::now();
    while live.bakes.get(&id).is_none_or(|b| b.retry_at.is_none()) {
        assert!(start.elapsed() < Duration::from_secs(20), "never tried");
        std::thread::sleep(Duration::from_millis(5));
        live.look_after_at(&show, &wants, t0);
    }
    let at = live.bakes[&id].retry_at.unwrap();
    assert!(live.bakes[&id].failed.is_none(), "not failed for good");
    for _ in 0..20 {
        live.look_after_at(&show, &wants, t0);
    }
    assert_eq!(
        live.said
            .iter()
            .filter(|s| s.contains("couldn't be started"))
            .count(),
        1,
        "{:?}",
        live.said
    );
    BAKE_REFUSED.store(false, Ordering::SeqCst);
    let start = Instant::now();
    while live.bakes[&id].done.is_none() {
        assert!(start.elapsed() < Duration::from_secs(20), "never baked");
        std::thread::sleep(Duration::from_millis(5));
        live.look_after_at(&show, &wants, at);
    }
    assert!(matches!(live.status[&id], Status::Read { kept: None, .. }));
    std::fs::remove_dir_all(&dir).ok();
}

/// Off, or a display no longer wanting it: nothing baked, nothing kept for
/// it (its own warp); the file is still read for its row while it names one.
#[test]
fn a_display_turned_off_bakes_nothing_and_keeps_nothing() {
    let dir = scratch("live-off");
    let file = dir.join("wall.mpcdi");
    one_region_file(&file);
    let (mut show, id) = show_with(&file, "proj1");
    let mut live = MpcdiLive {
        locate: here,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(id, (16, 9))];
    until(&mut live, &show, &wants, "baked", |l| {
        l.bakes.get(&id).is_some_and(|b| b.done.is_some())
    });
    show.outputs[0].mpcdi.as_mut().unwrap().on = false;
    live.look_after(&show, &wants);
    assert!(live.bakes.is_empty());
    assert!(live.region_of(&show, id).is_none());
    assert!(matches!(live.status.get(&id), Some(Status::Read { .. })));
    show.outputs[0].mpcdi = None;
    live.look_after(&show, &[]);
    assert!(live.files.is_empty() && live.status.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

static REPLACING: AtomicBool = AtomicBool::new(false);

/// A follower whose file was replaced on the primary: the new copy is on
/// its way while `REPLACING`.
fn replacing(p: &Path) -> Found {
    if REPLACING.load(Ordering::SeqCst) {
        Found::Arriving
    } else {
        here(p)
    }
}

/// A file replaced on the primary while a follower shows it: the last
/// whole read and its picture are kept while the new copy comes (no drop
/// to the display's own warp mid-show), and the new one is read once whole.
#[test]
fn a_replaced_file_keeps_its_last_picture_while_the_new_copy_comes() {
    let dir = scratch("live-replaced");
    let file = dir.join("wall.mpcdi");
    one_region_file(&file);
    let (show, id) = show_with(&file, "proj1");
    let mut live = MpcdiLive {
        locate: replacing,
        watch_every: Duration::ZERO,
        ..Default::default()
    };
    let wants = [want(id, (16, 9))];
    until(&mut live, &show, &wants, "baked", |l| {
        l.bakes.get(&id).is_some_and(|b| b.done.is_some())
    });
    let first = live.bakes[&id].done.as_ref().unwrap().0.clone();
    REPLACING.store(true, Ordering::SeqCst);
    until(&mut live, &show, &wants, "the copy seen coming", |l| {
        l.files[&file].stood == Some(Stood::Arriving)
    });
    for _ in 0..20 {
        live.look_after(&show, &wants);
    }
    assert!(
        matches!(live.status[&id], Status::Read { .. }),
        "{:?}",
        live.status
    );
    assert_eq!(live.bakes[&id].done.as_ref().unwrap().0, first, "kept");
    let r = TestRegion::new("proj1", (128, 72), (9, 9), |u, v| [u, v, 0.0]);
    write_file(&file, "2d", &[r]);
    REPLACING.store(false, Ordering::SeqCst);
    until(&mut live, &show, &wants, "the new copy read", |l| {
        matches!(
            l.status.get(&id),
            Some(Status::Read {
                resolution: (128, 72),
                ..
            })
        ) && l.bakes[&id].done.as_ref().unwrap().0.1 > first.1
    });
    std::fs::remove_dir_all(&dir).ok();
}
