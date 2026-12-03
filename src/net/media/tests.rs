//! The media manager: the order, the words, and the whole of it over
//! loopback (a primary and two followers with real hubs, a capped rate so
//! the order can be seen). Every wait is on a condition with a generous
//! limit: nothing assumes a fast machine.

use super::manager::{Config, Frame, Manager, Outgoing, Side};
use super::words::{self, Card};
use super::*;
use crate::net::hub::{Hub, HubConfig, NetAction, NetEvent, NetView};
use crate::net::node::{self, NodeId};
use crate::net::store::local::Policy;
use crate::net::store::pull::{Progress, PullOptions, Tier};
use crate::net::store::{Timeouts, paths};
use crate::show::{CueId, CueKind, CueType, GroupMode, Show};
use crate::timeline::TimelineKey;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ order

#[test]
fn a_computer_hears_of_the_order_before_the_port_whatever_the_timing() {
    // 0.24.4's review (C8): a computer joining just after the order went to
    // another (`soon` false) at a pass that sends the port to all (`again`)
    // was given the port with no order, and fetched in the manifest's order.
    use super::manager::{Sends, sends};
    let b = [false, true];
    for told in b {
        for served in b {
            for has_order in b {
                for soon in b {
                    for again in b {
                        for order_again in b {
                            let s = Sends {
                                told,
                                served,
                                has_order,
                                soon,
                                again,
                                order_again,
                            };
                            let (order, server) = sends(s);
                            assert!(!order || has_order, "{s:?}");
                            // Never the port to one without the order.
                            assert!(!server || told || order, "{s:?}");
                            // One never given the port: the order at once.
                            if !served && has_order {
                                assert!(order || told, "{s:?}");
                                assert!(server, "{s:?}");
                            }
                        }
                    }
                }
            }
        }
    }
    // The case that went wrong.
    let joined = Sends {
        told: false,
        served: false,
        has_order: true,
        soon: false,
        again: true,
        order_again: false,
    };
    assert_eq!(sends(joined), (true, true));
    // Its order changed: the new order at most once a second, the port as before.
    let changed = Sends {
        told: false,
        served: true,
        ..joined
    };
    assert_eq!(sends(changed), (false, false));
    assert_eq!(
        sends(Sends {
            soon: true,
            ..changed
        }),
        (true, true)
    );
}

fn file_cue(show: &mut Show, list: u32, name: &str) -> CueId {
    let at = show.list_end(list);
    let mut c = show.make_cue(
        CueType::Video,
        Some(PathBuf::from(format!("/media/{name}"))),
        at,
    );
    c.list = list;
    let id = c.id;
    show.cues.insert(at, c);
    id
}

fn names(order: &[String]) -> Vec<String> {
    order.iter().map(|p| words::file_name(p)).collect()
}

fn no_len(_: &crate::show::Cue) -> Option<f64> {
    None
}

#[test]
fn the_order_is_from_the_playhead_forward_then_behind_nearest_first() {
    let mut show = Show::default();
    show.cues.clear();
    let a = file_cue(&mut show, 0, "a.mp4");
    let _b = file_cue(&mut show, 0, "b.mp4");
    let c = file_cue(&mut show, 0, "c.mp4");
    let _d = file_cue(&mut show, 0, "d.mp4");
    // The same file again later: it ranks by its nearest use.
    let _a2 = file_cue(&mut show, 0, "a.mp4");
    let other = show.add_list("Second");
    let _f = file_cue(&mut show, other, "f.mp4");
    let g = file_cue(&mut show, other, "g.mp4");
    let mut at = Positions {
        active_list: 0,
        playhead: Some(c),
        others: vec![(other, Some(g))],
        timelines: Vec::new(),
    };
    let o = order(&show, &at, &mut no_len);
    assert_eq!(
        names(&o),
        ["c.mp4", "d.mp4", "a.mp4", "g.mp4", "b.mp4", "f.mp4"]
    );
    // Every used file, once each, as the show names it.
    assert_eq!(o.len(), 6);
    assert!(o.contains(&"/media/c.mp4".to_string()));
    // Jumping about: back to the start, then past the end.
    at.playhead = Some(a);
    assert_eq!(
        names(&order(&show, &at, &mut no_len)),
        ["a.mp4", "b.mp4", "c.mp4", "d.mp4", "g.mp4", "f.mp4"]
    );
    at.playhead = None;
    assert_eq!(
        names(&order(&show, &at, &mut no_len))[..4],
        ["g.mp4", "a.mp4", "d.mp4", "c.mp4"]
    );
    // The other list's playhead moves its files.
    at.playhead = Some(c);
    at.others = vec![];
    let o = names(&order(&show, &at, &mut no_len));
    assert_eq!(o[..3], ["c.mp4", "d.mp4", "a.mp4"]);
    assert_eq!(
        o[3..5],
        ["f.mp4", "g.mp4"],
        "from the first cue of a list never visited"
    );
}

#[test]
fn a_running_timeline_comes_after_the_active_list_from_its_clock() {
    let mut show = Show::default();
    show.cues.clear();
    let x = file_cue(&mut show, 0, "x.mp4");
    let other = show.add_list("Timelines");
    let at_end = show.list_end(other);
    let mut group = show.make_cue(CueType::Group, None, at_end);
    group.list = other;
    if let CueKind::Group(g) = &mut group.kind {
        g.mode = GroupMode::Timeline;
    }
    let gid = group.id;
    show.cues.insert(at_end, group);
    let mut kids = Vec::new();
    for (i, start) in [0.0, 5.0, 10.0].into_iter().enumerate() {
        let at_end = show.list_end(other);
        let mut c = show.make_cue(
            CueType::Video,
            Some(PathBuf::from(format!("/media/t{i}.mp4"))),
            at_end,
        );
        c.list = other;
        c.parent = Some(gid);
        c.pre_wait = start;
        kids.push(c.id);
        show.cues.insert(at_end, c);
    }
    assert_eq!(show.children(gid).len(), 3);
    let mut four = |_: &crate::show::Cue| Some(4.0);
    let at = Positions {
        active_list: 0,
        playhead: Some(x),
        others: vec![(other, Some(gid))],
        timelines: vec![(TimelineKey::Group(gid), 6.0)],
    };
    let o = names(&order(&show, &at, &mut four));
    assert_eq!(o, ["x.mp4", "t1.mp4", "t2.mp4", "t0.mp4"]);
    // Its signature moves when a clip begins or ends, not every tick.
    let s1 = order::signature(&show, &at, &mut four);
    let mut later = at.clone();
    later.timelines[0].1 = 6.5;
    assert_eq!(order::signature(&show, &later, &mut four), s1);
    later.timelines[0].1 = 9.5;
    assert_ne!(
        order::signature(&show, &later, &mut four),
        s1,
        "the clip at 5 is over"
    );
}

// ------------------------------------------------------------------ words

#[test]
fn the_card_says_what_it_waits_for() {
    let t = Local::Transferring(Transfer {
        done: 43,
        total: 100,
        eta_secs: Some(130.0),
        known: true,
    });
    assert_eq!(
        words::card(r"C:\Shows\Big Night\Clip.MOV", &t),
        Some(Card {
            heading: "Media transferring".into(),
            name: "Clip.MOV".into(),
            detail: "43 % · about 2 min".into(),
        })
    );
    let c = words::card("/m/a.mp4", &Local::NotFound).unwrap();
    assert_eq!(c.heading, "Media not found");
    assert!(c.detail.contains("/m/a.mp4"));
    assert_eq!(words::card("/m/a.mp4", &Local::Here("/x".into())), None);
    let waiting = words::card("/m/a.mp4", &Local::Transferring(Transfer::WAITING)).unwrap();
    assert_eq!(waiting.detail, "Waiting for the primary's list of media");
    let queued = Local::Transferring(Transfer {
        done: 0,
        total: 2_500_000_000,
        eta_secs: None,
        known: true,
    });
    assert_eq!(
        words::card("/m/a.mp4", &queued).unwrap().detail,
        "Waiting its turn · 2.5 GB"
    );
    // Never "100 %" for a file that isn't whole.
    let nearly = Transfer {
        done: 999,
        total: 1000,
        eta_secs: Some(0.5),
        known: true,
    };
    assert_eq!(words::transfer_line(&nearly), "99 % · nearly there");
}

#[test]
fn times_policies_and_progress_read_plainly() {
    assert_eq!(words::time_left(30.0), "less than a minute");
    assert_eq!(words::time_left(14.0 * 60.0), "about 14 min");
    assert_eq!(words::time_left(80.0 * 60.0), "about 1 h 20 min");
    assert_eq!(words::time_left(f64::NAN), "working out the time left");
    assert_eq!(words::policy(&Policy::default()), "Keeps 5 versions");
    let replace = Policy {
        replace_all: true,
        ..Policy::default()
    };
    assert_eq!(
        words::policy(&replace),
        "Replaces (keeps no older versions)"
    );
    let big = Policy {
        replace_over: Some(4_000_000_000),
        ..Policy::default()
    };
    assert_eq!(
        words::policy(&big),
        "Keeps 5 versions · replaces files over 4.0 GB"
    );
    let one = |here: u64, partial: u64, wanted: u64, eta: Option<f64>| Progress {
        manifest_id: Some("m".into()),
        used: Tier {
            files_wanted: 2,
            files_here: usize::from(here == wanted),
            files_not_found: 0,
            bytes_wanted: wanted,
            bytes_here: here,
            bytes_partial: partial,
        },
        library: Tier::default(),
        rate: Some(45_000_000.0),
        eta_secs: eta,
        computers: 1,
    };
    let a = one(500_000_000, 120_000_000, 1_000_000_000, Some(14.0 * 60.0));
    assert_eq!(
        words::progress(&a),
        "62 % · 380 MB left · 45 MB/s · about 14 min"
    );
    let b = one(0, 0, 1_000_000_000, None);
    let sum = Progress::sum(&[a.clone(), b]);
    assert_eq!(sum.computers, 2);
    assert_eq!(
        words::notice(&sum, 2).unwrap(),
        "Media transferring to 2 computers · 31 % · working out the time left · playback may \
         be less smooth meanwhile"
    );
    let done = Progress {
        used: Tier {
            files_wanted: 2,
            files_here: 2,
            bytes_wanted: 10,
            bytes_here: 10,
            ..Tier::default()
        },
        ..Progress::default()
    };
    assert_eq!(words::notice(&done, 0), None);
    assert_eq!(words::progress(&done), "All here · 2 files");
}

#[test]
fn alone_a_path_is_itself() {
    // (No finder is put in place by any test: managers in tests keep theirs.)
    let p = Path::new("/Shows/clip.mp4");
    assert_eq!(local_path(p), Local::Here(p.to_path_buf()));
}

#[test]
fn a_card_is_drawn_dark_with_its_words_and_black_when_asked() {
    let card = Card {
        heading: "Media transferring".into(),
        name: "clip.mp4".into(),
        detail: "43 % · about 2 min".into(),
    };
    let img = card::draw(&card, (640, 360), false);
    assert_eq!((img.width, img.height), (640, 360));
    let px = |x: u32, y: u32| &img.data[((y * 640 + x) * 4) as usize..][..4];
    assert_eq!(px(2, 2), card::BACKGROUND);
    // Something lighter than the card where the words are.
    let lit = img
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 120 && p[1] > 120)
        .count();
    assert!(lit > 200, "{lit} light pixels");
    let black = card::draw(&card, (64, 36), true);
    assert!(
        black
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [0, 0, 0, 255])
    );
}

// --------------------------------------------------------------- loopback

/// `span` free ports in a row.
fn free_range(span: u16) -> u16 {
    for _ in 0..200 {
        let base = 20_000 + (node::random_u64() % 40_000) as u16;
        let ok = crate::net::discover::ports(base, span).all(|p| {
            std::net::UdpSocket::bind(("127.0.0.1", p)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", p)).is_ok()
        });
        if ok {
            return base;
        }
    }
    panic!("no free ports");
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "newq-media-{name}-{}-{}",
        std::process::id(),
        node::random_u64()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Bytes that differ per file and per seed.
fn bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// One NewQ: its hub, its media manager and the show it has open.
struct Node {
    hub: Hub,
    mgr: Manager,
    show: Show,
    dir: PathBuf,
    at: Positions,
}

impl Node {
    fn id(&self) -> NodeId {
        self.hub.view().me.id
    }

    /// One pass of the app's: messages in, the manager, messages out, the report.
    fn pass(&mut self) {
        let v = self.hub.view();
        for ev in self.hub.take_events() {
            if let NetEvent::Message { from, msg } = ev {
                self.mgr.handle(from, &msg, &v);
            }
        }
        let out = self.mgr.update(Frame {
            net: &v,
            show: &self.show,
            show_dir: None,
            at: self.at.clone(),
            dur: &mut |_| None,
            ff: None,
        });
        for o in out {
            match o {
                Outgoing::To(id, m) => self.hub.send_to(id, m),
            }
        }
        self.hub.set_media(self.mgr.report());
    }

    /// Where this follower has the file a show path names.
    fn local(&self, path: &Path) -> Local {
        match self.mgr.finder() {
            Some(f) => f.local(path),
            None => Local::Here(path.to_path_buf()),
        }
    }
}

struct Rig {
    base: u16,
    dirs: Vec<PathBuf>,
}

impl Rig {
    fn new() -> Rig {
        Rig {
            base: free_range(4),
            dirs: Vec::new(),
        }
    }

    fn node(&mut self, name: &str, rate: Option<u64>, parallel: usize) -> Node {
        let dir = scratch(name);
        self.dirs.push(dir.clone());
        self.node_in(name, dir, rate, parallel)
    }

    fn node_in(&mut self, name: &str, dir: PathBuf, rate: Option<u64>, parallel: usize) -> Node {
        let mut me = node::load(&dir);
        me.name = Some(name.to_string());
        node::save(&dir, &me).unwrap();
        let hub = Hub::start(
            HubConfig {
                dir: dir.clone(),
                port_base: self.base,
                port_span: 4,
                lan: false,
            },
            || {},
        );
        let cfg = Config {
            dir: dir.clone(),
            lan: false,
            serve_rate: rate,
            pull: PullOptions {
                parallel,
                timeouts: Timeouts {
                    connect: Duration::from_secs(5),
                    idle: Duration::from_secs(10),
                },
                retry_wait: Duration::from_millis(100),
                retry_max: Duration::from_millis(1000),
                poll: Duration::from_millis(300),
                disk_retry: Duration::from_millis(500),
                ..PullOptions::default()
            },
            watch_every: Duration::from_millis(300),
            settle: Duration::from_millis(200),
            relist_every: Duration::from_secs(3600),
            global: false,
            every: Duration::from_millis(200),
        };
        Node {
            hub,
            mgr: Manager::new(cfg),
            show: Show::default(),
            dir,
            at: Positions::default(),
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        for d in &self.dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

/// Run every node's passes until `f` holds (up to a minute and a half).
fn until(nodes: &mut [&mut Node], what: &str, mut f: impl FnMut(&mut [&mut Node]) -> bool) {
    let began = Instant::now();
    loop {
        for n in nodes.iter_mut() {
            n.pass();
        }
        if f(nodes) {
            return;
        }
        assert!(
            began.elapsed() < Duration::from_secs(90),
            "waited too long for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A primary and followers it has adopted.
fn network(p: &mut Node, others: &mut [&mut Node]) {
    p.hub.ask(NetAction::BecomePrimary);
    for o in others.iter() {
        o.hub.ask(NetAction::SetOn(true));
    }
    let ids: Vec<NodeId> = others.iter().map(|o| o.id()).collect();
    let mut adopted = std::collections::HashSet::new();
    let began = Instant::now();
    loop {
        let v = p.hub.view();
        for id in &ids {
            if let Some(peer) = v.peer(*id)
                && peer.waiting
                && peer.connected
                && adopted.insert(*id)
            {
                p.hub.ask(NetAction::Adopt(*id));
            }
        }
        let all = ids.iter().all(|id| {
            v.peer(*id)
                .is_some_and(|x| x.ours && x.connected && x.status.is_some())
        }) && others
            .iter()
            .all(|o| o.hub.view().following.as_ref().is_some_and(|f| f.online));
        if all {
            return;
        }
        assert!(
            began.elapsed() < Duration::from_secs(60),
            "the computers weren't adopted: {v:#?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The same show on every node (until show sync is in): cues of these files,
/// in this order, and the library folders.
fn same_show(nodes: &mut [&mut Node], files: &[PathBuf], library: &[PathBuf]) {
    let mut show = Show::default();
    show.cues.clear();
    for f in files {
        let at = show.cues.len();
        let c = show.make_cue(CueType::Video, Some(f.clone()), at);
        show.cues.push(c);
    }
    show.library_folders = library.to_vec();
    for n in nodes.iter_mut() {
        n.show = show.clone();
        n.at = Positions {
            active_list: 0,
            playhead: show.cues.first().map(|c| c.id),
            ..Positions::default()
        };
    }
}

fn cue_of(show: &Show, file: &Path) -> CueId {
    show.cues
        .iter()
        .find(|c| c.kind.file_media().is_some_and(|m| m.file == file))
        .unwrap()
        .id
}

/// The paths a follower has, in the order they arrived: by when each object
/// was written whole (its file's time), not by when a pass saw it, as a pass
/// that comes late (a busy machine) sees several at once.
#[derive(Default)]
struct Arrivals(Vec<PathBuf>, Vec<std::time::SystemTime>);

impl Arrivals {
    fn note(&mut self, n: &Node, files: &[PathBuf]) {
        for f in files {
            if self.0.contains(f) {
                continue;
            }
            if let Local::Here(at) = n.local(f) {
                let made = std::fs::metadata(&at).and_then(|m| m.modified()).unwrap();
                let i = self.1.partition_point(|t| *t <= made);
                self.0.insert(i, f.clone());
                self.1.insert(i, made);
            }
        }
    }
}

#[test]
fn files_arrive_in_playhead_order_then_the_library_and_progress_reaches_the_primary() {
    let mut rig = Rig::new();
    let media = scratch("show-media");
    rig.dirs.push(media.clone());
    // Five clips the show uses, a library folder of two more.
    let files: Vec<PathBuf> = (0..5)
        .map(|i| {
            let f = media.join(format!("clip{i}.mp4"));
            std::fs::write(&f, bytes(60_000, i)).unwrap();
            f
        })
        .collect();
    let lib = media.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    for i in 0..2 {
        std::fs::write(lib.join(format!("spare{i}.mov")), bytes(30_000, 100 + i)).unwrap();
    }
    // 100 KB/s from the primary, one file at a time: the order shows.
    let mut p = rig.node("Booth", Some(100_000), 1);
    let mut a = rig.node("Left", None, 1);
    let mut b = rig.node("Right", None, 1);
    network(&mut p, &mut [&mut a, &mut b]);
    same_show(
        &mut [&mut p, &mut a, &mut b],
        &files,
        std::slice::from_ref(&lib),
    );
    // The playhead on the fourth clip.
    p.at.playhead = Some(cue_of(&p.show, &files[3]));
    let mut seen_a = Arrivals::default();
    let mut seen_b = Arrivals::default();
    let spares: Vec<PathBuf> = (0..2).map(|i| lib.join(format!("spare{i}.mov"))).collect();
    // A follower's card never hands out a partial file: whenever it says
    // Here, the file is whole and right.
    let want: HashMap<PathBuf, Vec<u8>> = files
        .iter()
        .map(|f| (f.clone(), std::fs::read(f).unwrap()))
        .collect();
    until(&mut [&mut p, &mut a, &mut b], "every file on both", |n| {
        let (p, rest) = n.split_first_mut().unwrap();
        let _ = p;
        for (i, f) in rest.iter().enumerate() {
            let seen = if i == 0 { &mut seen_a } else { &mut seen_b };
            seen.note(f, &files);
            for file in &files {
                if let Local::Here(at) = f.local(file) {
                    assert_eq!(std::fs::read(&at).unwrap(), want[file], "a whole file");
                }
            }
        }
        rest.iter().all(|f| {
            f.mgr
                .report()
                .is_some_and(|r| r.progress.all().complete() && r.progress.library.files_here == 2)
        })
    });
    // Nearest the playhead first: the fourth and fifth, then back from it.
    for seen in [&seen_a, &seen_b] {
        let order: Vec<String> = seen
            .0
            .iter()
            .map(|f| words::file_name(&paths::path_text(f)))
            .collect();
        assert_eq!(
            order,
            [
                "clip3.mp4",
                "clip4.mp4",
                "clip2.mp4",
                "clip1.mp4",
                "clip0.mp4"
            ],
            "arrivals"
        );
    }
    // The library is there too, as objects of the store.
    let store = a.mgr.store().unwrap();
    let m = store.current().unwrap();
    for s in &spares {
        let e = m.find(&paths::path_text(s)).unwrap();
        assert!(e.library);
        assert!(store.has(&e.object()));
    }
    // The primary hears of both, and adds them up.
    until(
        &mut [&mut p, &mut a, &mut b],
        "the sum on the primary",
        |n| {
            let v = n[0].mgr.view();
            v.sum
                .as_ref()
                .is_some_and(|s| s.computers == 2 && s.all().complete())
                && v.notice().is_none()
        },
    );
    let v = p.mgr.view();
    assert_eq!(v.side, Side::Primary);
    let sum = v.sum.clone().unwrap();
    assert_eq!(sum.used.files_here, 10);
    assert_eq!(sum.library.files_here, 4);
    assert!(v.lacking.is_empty());
    assert_eq!(v.folders.len(), 1);
    assert_eq!(v.folders[0].files, 2);
    assert_eq!(v.folders[0].bytes, 60_000);
}

#[test]
fn a_jump_reorders_without_fetching_again_and_marks_follow_the_reports() {
    let mut rig = Rig::new();
    let media = scratch("jump-media");
    rig.dirs.push(media.clone());
    let files: Vec<PathBuf> = (0..6)
        .map(|i| {
            let f = media.join(format!("j{i}.mp4"));
            std::fs::write(&f, bytes(50_000, 10 + i)).unwrap();
            f
        })
        .collect();
    let mut p = rig.node("Booth", Some(60_000), 1);
    let mut a = rig.node("Left", None, 1);
    network(&mut p, &mut [&mut a]);
    same_show(&mut [&mut p, &mut a], &files, &[]);
    let mut seen = Arrivals::default();
    // While the first file is on its way, the primary's marks say so.
    until(&mut [&mut p, &mut a], "a mark on the primary", |n| {
        n[0].mgr
            .view()
            .lacks(&files[1])
            .is_some_and(|l| !l.is_empty())
    });
    until(&mut [&mut p, &mut a], "the first file", |n| {
        seen.note(n[1], &files);
        !seen.0.is_empty()
    });
    assert_eq!(seen.0[0], files[0]);
    // A jump to the last file: it comes next once the follower takes the new
    // order up (when the transfer in flight then ends; on a busy machine the
    // order may reach it after another has begun). The snapshot that first
    // counts the order taken up also counts the transfer it started.
    let puller = a.mgr.puller().unwrap();
    let orders = puller.snapshot().reorders;
    p.at.playhead = Some(cue_of(&p.show, &files[5]));
    let mut started_by = None;
    until(&mut [&mut p, &mut a], "every file", |n| {
        seen.note(n[1], &files);
        let s = puller.snapshot();
        if started_by.is_none() && s.reorders > orders {
            started_by = Some(s.started);
        }
        seen.0.len() == files.len()
    });
    let started_by = started_by.expect("the new order taken up");
    let at5 = seen.0.iter().position(|f| *f == files[5]).unwrap();
    assert!(
        at5 < started_by,
        "the jumped-to file came next ({started_by} started by then): {:?}",
        seen.0
    );
    // Nothing was fetched twice.
    let total: u64 = 6 * 50_000;
    until(&mut [&mut p, &mut a], "the puller's count", |_| {
        puller.snapshot().received >= total
    });
    assert_eq!(puller.snapshot().received, total);
    until(&mut [&mut p, &mut a], "the marks to clear", |n| {
        n[0].mgr.view().lacking.is_empty()
    });
}

#[test]
fn files_added_and_changed_reach_the_followers_kept_as_versions_or_replaced() {
    let mut rig = Rig::new();
    let media = scratch("change-media");
    rig.dirs.push(media.clone());
    let mut files: Vec<PathBuf> = (0..2)
        .map(|i| {
            let f = media.join(format!("v{i}.mp4"));
            std::fs::write(&f, bytes(20_000, 50 + i)).unwrap();
            f
        })
        .collect();
    let mut p = rig.node("Booth", None, 2);
    let mut keep = rig.node("Keeps", None, 2);
    let mut repl = rig.node("Replaces", None, 2);
    network(&mut p, &mut [&mut keep, &mut repl]);
    same_show(&mut [&mut p, &mut keep, &mut repl], &files, &[]);
    let all_here = |n: &Node, files: &[PathBuf]| files.iter().all(|f| n.local(f).is_here());
    until(
        &mut [&mut p, &mut keep, &mut repl],
        "both files on both",
        |n| all_here(n[1], &files) && all_here(n[2], &files),
    );
    // The primary sets the second one to replace.
    let rid = repl.id();
    p.hub.send_to(
        rid,
        crate::net::proto::Msg::MediaPolicy {
            keep: 5,
            replace_all: true,
            replace_over: None,
        },
    );
    until(
        &mut [&mut p, &mut keep, &mut repl],
        "the policy to be kept",
        |n| n[2].mgr.report().is_some_and(|r| r.policy.replace_all),
    );
    assert!(
        std::fs::read_to_string(repl.dir.join("media-policy.json"))
            .unwrap()
            .contains("\"replace_all\": true")
    );
    // A file added to the show on the primary (and on the others: show sync
    // isn't in yet) reaches them.
    let added = media.join("added.mp4");
    std::fs::write(&added, bytes(15_000, 77)).unwrap();
    files.push(added.clone());
    same_show(&mut [&mut p, &mut keep, &mut repl], &files, &[]);
    until(&mut [&mut p, &mut keep, &mut repl], "the added file", |n| {
        n[1].local(&added).is_here() && n[2].local(&added).is_here()
    });
    // A file changed on the primary: a new version; the old object stays on
    // the computer that keeps versions and goes from the one that replaces.
    let old_key = |n: &Node| {
        let m = n.mgr.store().unwrap().current().unwrap();
        m.find(&paths::path_text(&files[0])).unwrap().object()
    };
    let (k_old, r_old) = (old_key(&keep), old_key(&repl));
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&files[0], bytes(20_000, 999)).unwrap();
    let new_bytes = std::fs::read(&files[0]).unwrap();
    until(
        &mut [&mut p, &mut keep, &mut repl],
        "the new version",
        |n| {
            [1, 2].iter().all(|&i| match n[i].local(&files[0]) {
                Local::Here(at) => std::fs::read(at).is_ok_and(|b| b == new_bytes),
                _ => false,
            })
        },
    );
    until(
        &mut [&mut p, &mut keep, &mut repl],
        "the old one to go where it is replaced",
        |n| !n[2].mgr.store().unwrap().has(&r_old),
    );
    assert!(keep.mgr.store().unwrap().has(&k_old), "kept as a version");
}

#[test]
fn a_follower_that_restarts_resumes() {
    let mut rig = Rig::new();
    let media = scratch("resume-media");
    rig.dirs.push(media.clone());
    let big = media.join("big.mp4");
    std::fs::write(&big, bytes(400_000, 5)).unwrap();
    let files = vec![big.clone()];
    let mut p = rig.node("Booth", Some(80_000), 1);
    let mut a = rig.node("Left", None, 1);
    network(&mut p, &mut [&mut a]);
    same_show(&mut [&mut p, &mut a], &files, &[]);
    until(
        &mut [&mut p, &mut a],
        "part of the file",
        |n| matches!(n[1].local(&big), Local::Transferring(t) if t.known && t.done > 100_000),
    );
    // NewQ on that computer stops and starts again (the same folder).
    let dir = a.dir.clone();
    drop(a);
    let mut a = rig.node_in("Left", dir, None, 1);
    same_show(&mut [&mut a], &files, &[]);
    a.at = p.at.clone();
    until(&mut [&mut p, &mut a], "the whole file", |n| {
        n[1].local(&big).is_here()
    });
    let got = a.mgr.puller().unwrap().snapshot().received;
    assert!(got < 380_000, "resumed, not fetched again: {got} bytes");
    match a.local(&big) {
        Local::Here(at) => assert_eq!(std::fs::read(at).unwrap(), std::fs::read(&big).unwrap()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn alone_the_manager_does_nothing() {
    let mut rig = Rig::new();
    let mut n = rig.node("Alone", None, 1);
    for _ in 0..5 {
        n.pass();
        std::thread::sleep(Duration::from_millis(20));
    }
    let v = n.mgr.view();
    assert_eq!(v.side, Side::Off);
    assert!(n.mgr.report().is_none());
    assert!(!n.dir.join("media").exists(), "no store made");
    assert!(!n.dir.join("media-hashes.json").exists());
    let _: &NetView = &n.hub.view();
    let _ = Arc::new(());
}

// ---- Take control (stage 5) ----

/// The backup takes control with the show's files only in its store (the
/// old primary's paths are gone): it plays them from there, serves them, and
/// a computer that joins after (or lacks a file) gets them; a file the new
/// primary hasn't got is said, and comes from a display that has it.
#[test]
fn after_taking_control_the_media_is_served_from_the_store() {
    let mut rig = Rig::new();
    let media = scratch("takeover-media");
    rig.dirs.push(media.clone());
    let files: Vec<PathBuf> = (0..3)
        .map(|i| {
            let f = media.join(format!("clip{i}.mp4"));
            std::fs::write(&f, bytes(50_000, 40 + i)).unwrap();
            f
        })
        .collect();
    let want: HashMap<PathBuf, Vec<u8>> = files
        .iter()
        .map(|f| (f.clone(), std::fs::read(f).unwrap()))
        .collect();
    let mut p = rig.node("Booth", None, 2);
    let mut a = rig.node("Backup", None, 2);
    let mut b = rig.node("Left", None, 2);
    network(&mut p, &mut [&mut a, &mut b]);
    same_show(&mut [&mut p, &mut a, &mut b], &files, &[]);
    let aid = a.id();
    p.hub
        .ask(NetAction::SetRole(aid, crate::net::node::Role::Backup));
    until(&mut [&mut p, &mut a, &mut b], "every file on both", |n| {
        n[1..]
            .iter()
            .all(|f| files.iter().all(|x| f.local(x).is_here()))
            && n[1].hub.view().me.role == crate::net::node::Role::Backup
    });
    // The primary goes, and its files with it (on another computer they
    // were never at these paths).
    drop(p);
    for f in &files {
        std::fs::remove_file(f).unwrap();
    }
    a.hub.ask(NetAction::TakeControl);
    until(
        &mut [&mut a, &mut b],
        "the backup to serve the media",
        |n| {
            let v = n[0].mgr.view();
            v.side == Side::Primary && v.from_store && v.served.is_some_and(|(k, _)| k == 3)
        },
    );
    // It plays the files from its store, whole.
    let fi = a.mgr.primary_finder().expect("a finder");
    for f in &files {
        match fi.local(f) {
            Local::Here(at) => {
                assert_ne!(&at, f);
                assert_eq!(std::fs::read(&at).unwrap(), want[f]);
            }
            other => panic!("{other:?}"),
        }
        assert!(
            fi.facts(f).is_none(),
            "no FFmpeg here: no facts, and none made up"
        );
    }
    // A computer that joins now gets every file from it.
    let mut c = rig.node("Late", None, 2);
    c.show = a.show.clone();
    c.at = a.at.clone();
    c.hub.ask(NetAction::SetOn(true));
    let cid = c.id();
    let mut asked = false;
    until(
        &mut [&mut a, &mut b, &mut c],
        "the late computer to have every file",
        |n| {
            let v = n[0].hub.view();
            if !asked && v.peer(cid).is_some_and(|x| x.waiting && x.connected) {
                n[0].hub.ask(NetAction::Adopt(cid));
                asked = true;
            }
            n[2].mgr.finder().is_some() && files.iter().all(|x| n[2].local(x).is_here())
        },
    );
    for f in &files {
        match c.local(f) {
            Local::Here(at) => assert_eq!(
                std::fs::read(&at).unwrap_or_else(|e| panic!("{}: {e}", at.display())),
                want[f]
            ),
            other => panic!("{other:?}"),
        }
    }
    // A file the new primary lacks: said on its page, "not found" here, and
    // still played (and sent) by the computers that have it.
    let store = fi.0.clone();
    let gone = store
        .find_latest(&paths::path_text(&files[1]))
        .unwrap()
        .object();
    store.remove_object(&gone);
    // A change to the show makes the list again.
    let extra = media.join("added-here.mp4");
    std::fs::write(&extra, bytes(10_000, 99)).unwrap();
    let cue = a.show.make_cue(CueType::Video, Some(extra.clone()), 3);
    a.show.cues.push(cue);
    until(&mut [&mut a, &mut b, &mut c], "the lack to be said", |n| {
        n[0].mgr.view().lacking_here == 1
    });
    assert_eq!(fi.local(&files[1]), Local::NotFound);
    assert!(
        fi.local(&extra).is_here(),
        "a file added here plays where it is"
    );
    assert!(b.local(&files[1]).is_here(), "the display keeps it");
}

// ------------------------------------------------------------ sequences

/// An image sequence (`media::sequence`) travels as its frames: each one
/// hashed and fetched as a file is, and on the follower it is not here until
/// every frame is (R20: never a partial set); then the store's verified
/// objects are put together under the frames' own names, which FFmpeg's
/// `image2` reads.
#[test]
fn an_image_sequence_reaches_a_follower_whole_and_is_here_only_once_every_frame_is() {
    let mut rig = Rig::new();
    let media = scratch("seq-media");
    rig.dirs.push(media.clone());
    let frames: Vec<PathBuf> = (1..=20)
        .map(|i| {
            let f = media.join(format!("f_{i:03}.png"));
            std::fs::write(&f, bytes(4_000, 500 + i)).unwrap();
            f
        })
        .collect();
    // A film the show uses before it, and a file in the folder that looks
    // like a frame but is no part of the sequence.
    let film = media.join("film.mp4");
    std::fs::write(&film, bytes(8_000, 9)).unwrap();
    std::fs::write(media.join("f_099.png"), bytes(100, 99)).unwrap();
    // 40 KB/s, one file at a time: the sequence is seen on its way.
    let mut p = rig.node("Booth", Some(40_000), 1);
    let mut a = rig.node("Left", None, 1);
    network(&mut p, &mut [&mut a]);
    same_show(&mut [&mut p, &mut a], std::slice::from_ref(&film), &[]);
    let pattern = media.join("f_%03d.png");
    let seq = crate::show::ImageSequence {
        start: 1,
        count: 20,
        fps: 25.0,
    };
    for n in [&mut p, &mut a] {
        let at = n.show.cues.len();
        let mut c = n.show.make_cue(CueType::Video, Some(pattern.clone()), at);
        c.kind.media_mut().unwrap().sequence = Some(seq);
        n.show.cues.push(c);
    }
    // Every frame is one of the show's files; the pattern itself is none.
    let listed = crate::net::store::manifest::media_paths(&p.show);
    assert_eq!(listed.len(), 21);
    assert_eq!(&listed[1..], &frames[..]);
    let mut was_coming = false;
    until(&mut [&mut p, &mut a], "every frame on the follower", |n| {
        let f = n[1].mgr.finder().unwrap();
        let here = frames.iter().filter(|fr| f.local(fr).is_here()).count();
        if here == frames.len() {
            return true;
        }
        // Until then, never here.
        match local_sequence(&*f, &pattern, &seq) {
            Local::Here(_) => panic!("here with {here} frames of 20"),
            Local::Transferring(t) => {
                was_coming = true;
                assert!(t.percent() < 100.0);
                false
            }
            Local::NotFound => panic!("a frame no computer has"),
        }
    });
    assert!(was_coming, "it was seen on its way");
    // The follower puts it together by itself, ahead of its cue (no one
    // asks here): once done, asking answers at once.
    let links = a.mgr.store().unwrap().links();
    until(&mut [&mut p, &mut a], "the sequence put together", |_| {
        links.busy() == 0
            && std::fs::read_dir(links.root()).is_ok_and(|rd| {
                rd.flatten()
                    .any(|e| !e.file_name().to_string_lossy().starts_with('.'))
            })
    });
    let f = a.mgr.finder().unwrap();
    let Local::Here(at) = local_sequence(&*f, &pattern, &seq) else {
        panic!("not ready at once")
    };
    assert_eq!(at.file_name().unwrap(), "f_%03d.png");
    // In the follower's store, every frame under its own name, whole.
    let dir = at.parent().unwrap();
    assert!(
        dir.starts_with(a.mgr.store().unwrap().root()),
        "{}",
        dir.display()
    );
    for (i, fr) in frames.iter().enumerate() {
        let name = format!("f_{:03}.png", i + 1);
        assert_eq!(
            std::fs::read(dir.join(&name)).unwrap(),
            std::fs::read(fr).unwrap(),
            "{name}"
        );
    }
    assert!(!dir.join("f_099.png").exists(), "no frame that isn't its");
    // Asked again, the same folder (made once).
    assert_eq!(local_sequence(&*f, &pattern, &seq), Local::Here(at));
}

#[test]
fn only_a_sequences_first_frame_is_read_for_its_facts() {
    let seqs = vec![(
        PathBuf::from("/m/shot_%04d.png"),
        crate::show::ImageSequence {
            start: 5,
            count: 3,
            fps: 25.0,
        },
    )];
    let later = crate::net::store::manifest::LaterFrames::of(&seqs);
    assert!(!later.contains(Path::new("/m/shot_0005.png")));
    assert!(later.contains(Path::new("/m/shot_0006.png")));
    assert!(later.contains(Path::new("/m/shot_0007.png")));
    assert!(!later.contains(Path::new("/m/other_0006.png")));
    assert!(!later.contains(Path::new("/elsewhere/shot_0006.png")));
    assert!(!crate::net::store::manifest::LaterFrames::default().contains(Path::new("/m/a.png")));
}

#[test]
fn a_show_without_sequences_lists_and_orders_its_files_as_before() {
    let mut show = Show::default();
    show.cues.clear();
    let a = file_cue(&mut show, 0, "a.mp4");
    let _b = file_cue(&mut show, 0, "b.wav");
    let listed = crate::net::store::manifest::media_paths(&show);
    let lean = crate::net::store::manifest::media_paths_lean(&show);
    assert_eq!(listed, lean);
    // What it was: each cue's file, once, in the show's order.
    let before: Vec<PathBuf> = show
        .cues
        .iter()
        .filter_map(|c| c.kind.linked_media())
        .map(|m| m.file.clone())
        .collect();
    assert_eq!(listed, before);
    assert!(crate::net::store::manifest::sequences(&show).is_empty());
    let at = Positions {
        playhead: Some(a),
        ..Positions::default()
    };
    assert_eq!(names(&order(&show, &at, &mut no_len)), ["a.mp4", "b.wav"]);
}

#[test]
fn a_sequences_frames_are_fetched_in_their_order_where_its_cue_stands() {
    let mut show = Show::default();
    show.cues.clear();
    let a = file_cue(&mut show, 0, "a.mp4");
    let at = show.list_end(0);
    let mut c = show.make_cue(CueType::Video, Some(PathBuf::from("/media/s_%02d.png")), at);
    c.kind.media_mut().unwrap().sequence = Some(crate::show::ImageSequence {
        start: 8,
        count: 3,
        fps: 25.0,
    });
    show.cues.insert(at, c);
    let _b = file_cue(&mut show, 0, "b.wav");
    let at = Positions {
        playhead: Some(a),
        ..Positions::default()
    };
    assert_eq!(
        names(&order(&show, &at, &mut no_len)),
        ["a.mp4", "s_08.png", "s_09.png", "s_10.png", "b.wav"]
    );
}

/// A primary that took control: frames where the show names them are read
/// there; a mix of the store's objects (the old primary's version) and this
/// computer's own files is not played.
#[test]
fn a_sequence_half_from_the_store_and_half_from_this_disk_is_not_played() {
    struct Mixed(usize);
    impl Finder for Mixed {
        fn local(&self, p: &Path) -> Local {
            let n: usize = p
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .trim_start_matches("f_")
                .parse()
                .unwrap();
            if n <= self.0 {
                Local::Here(PathBuf::from(format!("/store/objects/{n:02}.png")))
            } else {
                Local::Here(p.to_path_buf())
            }
        }
        fn facts(&self, _: &Path) -> Option<crate::net::store::manifest::Facts> {
            None
        }
        fn generation(&self) -> u64 {
            0
        }
    }
    let file = Path::new("/show/f_%02d.png");
    let seq = crate::show::ImageSequence {
        start: 1,
        count: 4,
        fps: 25.0,
    };
    // All on this disk, where the show names them: read there.
    assert_eq!(
        local_sequence(&Mixed(0), file, &seq),
        Local::Here(file.to_path_buf())
    );
    // Two from the store, two from this disk: not played.
    assert_eq!(local_sequence(&Mixed(2), file, &seq), Local::NotFound);
}

#[test]
fn a_sequences_frames_on_their_way_are_one_lack_and_overlapping_firsts_get_facts() {
    use crate::net::store::manifest::LaterFrames;
    let seqs = LaterFrames::of(&[
        (
            PathBuf::from("/m/s_%04d.png"),
            crate::show::ImageSequence {
                start: 1,
                count: 3000,
                fps: 25.0,
            },
        ),
        // A second sequence of the same frames, from frame 10.
        (
            PathBuf::from("/m/s_%04d.png"),
            crate::show::ImageSequence {
                start: 10,
                count: 5,
                fps: 25.0,
            },
        ),
    ]);
    // 3000 frames on their way and a film: two lacks, not 2000 frames.
    let on_way = (1..=3000)
        .map(|n| (format!("/m/s_{n:04}.png"), 10, 100))
        .chain(std::iter::once(("/m/film.mp4".to_string(), 0, 50)));
    let lacks = super::manager::lacks_of(on_way, &seqs);
    assert_eq!(
        lacks.len(),
        2,
        "{:?}",
        lacks.iter().map(|l| &l.path).collect::<Vec<_>>()
    );
    assert_eq!(lacks[0].path, "/m/film.mp4");
    // The first frame's path is in this system's spelling; the network
    // matches paths by their key, whichever way the slashes lean.
    assert_eq!(
        (
            crate::net::store::paths::path_key(&lacks[1].path),
            lacks[1].done,
            lacks[1].total
        ),
        ("/m/s_0001.png".to_string(), 30_000, 300_000)
    );
    // Frame 10 is the second sequence's first: read for its facts.
    assert!(!seqs.contains(Path::new("/m/s_0010.png")));
    assert!(seqs.contains(Path::new("/m/s_0011.png")));
    // Past the sequences' frames: none of theirs.
    assert!(!seqs.contains(Path::new("/m/s_3001.png")));
}

#[test]
fn the_order_sends_a_sequence_as_its_range_and_an_older_newq_still_reads_it() {
    let mut show = Show::default();
    show.cues.clear();
    let a = file_cue(&mut show, 0, "a.mp4");
    let at = show.list_end(0);
    let mut c = show.make_cue(CueType::Video, Some(PathBuf::from("/media/s_%05d.png")), at);
    c.kind.media_mut().unwrap().sequence = Some(crate::show::ImageSequence {
        start: 1,
        count: 50_000,
        fps: 25.0,
    });
    show.cues.insert(at, c);
    file_cue(&mut show, 0, "b.wav");
    let at = Positions {
        playhead: Some(a),
        ..Positions::default()
    };
    // Sent: three paths and the range, not 50,000 frames.
    let sent = super::order::order_sent(&show, &at, &mut no_len);
    assert_eq!(names(&sent.paths), ["a.mp4", "s_00001.png", "b.wav"]);
    assert_eq!(sent.sequences.len(), 1);
    assert_eq!(
        (
            sent.sequences[0].at,
            sent.sequences[0].start,
            sent.sequences[0].count
        ),
        (1, 1, 50_000)
    );
    // Put in its place on the computer: every frame, in order.
    let full = sent.expand();
    assert_eq!(full.len(), 50_002);
    assert_eq!(words::file_name(&full[1]), "s_00001.png");
    assert_eq!(words::file_name(&full[50_000]), "s_50000.png");
    assert_eq!(words::file_name(&full[50_001]), "b.wav");
    // On the wire; an older NewQ reads the paths alone (the other frames it
    // fetches after the files named), and a newer reads an older's message.
    let msg = crate::net::proto::Msg::MediaOrder {
        paths: sent.paths.clone(),
        sequences: sent.sequences.clone(),
    };
    let json = serde_json::to_string(&msg).unwrap();
    #[derive(serde::Deserialize)]
    #[serde(tag = "t", rename_all = "snake_case")]
    enum Older {
        MediaOrder { paths: Vec<String> },
    }
    let Older::MediaOrder { paths } = serde_json::from_str(&json).unwrap();
    assert_eq!(paths, sent.paths);
    let old = r#"{"t":"media_order","paths":["/media/a.mp4"]}"#;
    assert_eq!(
        serde_json::from_str::<crate::net::proto::Msg>(old).unwrap(),
        crate::net::proto::Msg::MediaOrder {
            paths: vec!["/media/a.mp4".into()],
            sequences: Vec::new()
        }
    );
}
