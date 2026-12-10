//! The order the other computers fetch the show's files in (ruling R17),
//! worked out on the primary, which knows the playheads: nearest first.
//!
//! 1. the active list's cues from its playhead forward;
//! 2. each running timeline's clips from its clock forward (what is playing
//!    at the clock first);
//! 3. the other lists from their playheads forward;
//! 4. everything before the playheads, nearest first (the active list's, the
//!    timelines', then the other lists');
//! 5. anything left (a list never visited).
//!
//! A file used several times ranks by its nearest use. The library comes
//! after all of these on its own (the puller does that).

use crate::net::proto::OrderedSequence;
use crate::net::store::paths;
use crate::show::{CueId, Show};
use crate::timeline::TimelineKey;
use std::collections::HashSet;

/// Where the show stands, as the primary sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Positions {
    /// The list GO is for, and its playhead.
    pub active_list: u32,
    pub playhead: Option<CueId>,
    /// The other lists' playheads.
    pub others: Vec<(u32, Option<CueId>)>,
    /// The timelines running (or paused part way), with their clocks.
    pub timelines: Vec<(TimelineKey, f64)>,
}

/// The order as sent: the paths, an image sequence by its first frame, and
/// the sequences to put in their places (`expand`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Order {
    pub paths: Vec<String>,
    pub sequences: Vec<OrderedSequence>,
}

impl Order {
    /// Every path, each sequence's frames in its place (on a thread: a
    /// sequence can be thousands of frames).
    pub fn expand(&self) -> Vec<String> {
        if self.sequences.is_empty() {
            return self.paths.clone();
        }
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(self.paths.len());
        for (i, p) in self.paths.iter().enumerate() {
            let here: Vec<&OrderedSequence> = self
                .sequences
                .iter()
                .filter(|s| s.at as usize == i)
                .collect();
            if here.is_empty() {
                if seen.insert(paths::path_key(p)) {
                    out.push(p.clone());
                }
                continue;
            }
            for s in here {
                let seq = crate::show::ImageSequence {
                    start: s.start,
                    count: s.count,
                    fps: crate::media::sequence::DEFAULT_FPS,
                };
                for f in crate::media::sequence::frame_paths(std::path::Path::new(&s.file), &seq) {
                    let t = paths::path_text(&f);
                    if seen.insert(paths::path_key(&t)) {
                        out.push(t);
                    }
                }
            }
            if seen.insert(paths::path_key(p)) {
                out.push(p.clone());
            }
        }
        out
    }
}

/// Collects paths once each, in the order first met.
struct Ranked {
    seen: HashSet<String>,
    out: Vec<String>,
    sequences: Vec<OrderedSequence>,
    /// The alternative files of the variant choices not in use
    /// (`show::variants`): after every file the show plays now.
    others: Vec<String>,
}

impl Ranked {
    fn push_cue(&mut self, show: &Show, id: CueId) {
        let Some(own) = show.cue(id) else {
            return;
        };
        // The file of the variant choice in use goes in the cue's place; the
        // other choices' at the end.
        let c = &*own.played(show.choice_for(own));
        if let Some(v) = &own.variants {
            let now = c.kind.media().map(|m| &m.file);
            for f in v.files.values().filter(|f| !f.as_os_str().is_empty()) {
                if Some(f) != now {
                    self.others.push(paths::path_text(f));
                }
            }
            if let Some(m) = own.kind.media()
                && Some(&m.file) != now
                && !m.file.as_os_str().is_empty()
            {
                self.others.push(paths::path_text(&m.file));
            }
        }
        // Its mask file (`show::masks`) goes with it.
        if let Some(f) = c.kind.media().and_then(|m| m.mask.file()) {
            let text = paths::path_text(f);
            if self.seen.insert(paths::path_key(&text)) {
                self.out.push(text);
            }
        }
        let Some(m) = c.kind.linked_media() else {
            return;
        };
        // An image sequence is its first frame here, its frames put in its
        // place by the computer (`Order::expand`), never listed here.
        if let Some(seq) = m.sequence_here() {
            let s = seq.safe();
            let first = paths::path_text(&m.probe_file());
            if self.seen.insert(paths::path_key(&first)) {
                self.sequences.push(OrderedSequence {
                    at: self.out.len() as u32,
                    file: paths::path_text(&m.file),
                    start: s.start,
                    count: s.count,
                });
                self.out.push(first);
            }
            return;
        }
        if m.file.as_os_str().is_empty() {
            return;
        }
        let text = paths::path_text(&m.file);
        if self.seen.insert(paths::path_key(&text)) {
            self.out.push(text);
        }
    }
}

/// The ids of a list's cues in the show's order (groups with their children),
/// split at the playhead: from it on, and before it (nearest first).
fn split(show: &Show, list: u32, playhead: Option<CueId>) -> (Vec<CueId>, Vec<CueId>) {
    let range = show.list_range(list);
    let ids: Vec<CueId> = show.cues[range.clone()].iter().map(|c| c.id).collect();
    let at = playhead
        .and_then(|p| ids.iter().position(|&i| i == p))
        // No playhead (or it is past the end): everything is before it.
        .unwrap_or(if playhead.is_some() { 0 } else { ids.len() });
    let ahead = ids[at..].to_vec();
    let mut behind = ids[..at].to_vec();
    behind.reverse();
    (ahead, behind)
}

/// A timeline's clips split at its clock: what plays there and after (by
/// start), and what is over before it (latest first). `dur` is a cue's length
/// (None: not known, then a clip begun before the clock counts as playing).
fn split_timeline(
    show: &Show,
    key: TimelineKey,
    pos: f64,
    dur: &mut dyn FnMut(&crate::show::Cue) -> Option<f64>,
) -> (Vec<CueId>, Vec<CueId>) {
    let mut lens = |c: &crate::show::Cue| Some(dur(c));
    let mut clips = crate::timeline::model::clips(show, key, &mut lens);
    clips.sort_by(|a, b| a.start.total_cmp(&b.start));
    let (mut ahead, mut behind) = (Vec::new(), Vec::new());
    for c in &clips {
        let over = c.len.is_some_and(|l| c.start + l < pos);
        if over {
            behind.push(c.id);
        } else {
            ahead.push(c.id);
        }
    }
    behind.reverse();
    (ahead, behind)
}

/// The show's used files, nearest the playheads first, as the show names
/// them (the primary's spelling). Every file the show uses is in it.
#[cfg_attr(not(test), allow(dead_code))]
pub fn order(
    show: &Show,
    at: &Positions,
    dur: &mut dyn FnMut(&crate::show::Cue) -> Option<f64>,
) -> Vec<String> {
    order_sent(show, at, dur).expand()
}

/// `order` as it is sent: a sequence by its first frame and its range, not
/// its thousands of frames (worked out on the main loop each time the
/// playheads move).
pub fn order_sent(
    show: &Show,
    at: &Positions,
    dur: &mut dyn FnMut(&crate::show::Cue) -> Option<f64>,
) -> Order {
    let mut r = Ranked {
        seen: HashSet::new(),
        out: Vec::new(),
        sequences: Vec::new(),
        others: Vec::new(),
    };
    let (active_ahead, active_behind) = split(show, at.active_list, at.playhead);
    let timelines: Vec<(Vec<CueId>, Vec<CueId>)> = at
        .timelines
        .iter()
        .map(|(k, pos)| split_timeline(show, *k, *pos, dur))
        .collect();
    let mut lists: Vec<u32> = show
        .list_ids()
        .into_iter()
        .filter(|l| *l != at.active_list)
        .collect();
    lists.sort_unstable();
    let others: Vec<(Vec<CueId>, Vec<CueId>)> = lists
        .iter()
        .map(|l| {
            let ph = at
                .others
                .iter()
                .find(|(n, _)| n == l)
                .and_then(|(_, p)| *p)
                // A list never visited: from its first cue.
                .or_else(|| show.cues[show.list_range(*l)].first().map(|c| c.id));
            split(show, *l, ph)
        })
        .collect();
    for id in &active_ahead {
        r.push_cue(show, *id);
    }
    for (ahead, _) in &timelines {
        for id in ahead {
            r.push_cue(show, *id);
        }
    }
    for (ahead, _) in &others {
        for id in ahead {
            r.push_cue(show, *id);
        }
    }
    for id in &active_behind {
        r.push_cue(show, *id);
    }
    for (_, behind) in &timelines {
        for id in behind {
            r.push_cue(show, *id);
        }
    }
    for (_, behind) in &others {
        for id in behind {
            r.push_cue(show, *id);
        }
    }
    for c in &show.cues {
        r.push_cue(show, c.id);
    }
    for text in std::mem::take(&mut r.others) {
        if r.seen.insert(paths::path_key(&text)) {
            r.out.push(text);
        }
    }
    Order {
        paths: r.out,
        sequences: r.sequences,
    }
}

/// What the order depends on, coarsely: the playheads and, per running
/// timeline, how many of its clips have begun (a clip boundary crossed), so
/// it is worked out again only when one of those moves.
pub fn signature(
    show: &Show,
    at: &Positions,
    dur: &mut dyn FnMut(&crate::show::Cue) -> Option<f64>,
) -> Vec<u64> {
    let mut sig = vec![
        u64::from(at.active_list),
        at.playhead.map_or(u64::MAX, |p| p.0),
    ];
    // A variant switch puts another choice's files first.
    for (set, choice) in show.choices_in_use() {
        sig.push(u64::from(set) << 32 | u64::from(choice));
    }
    for (l, p) in &at.others {
        sig.push(u64::from(*l));
        sig.push(p.map_or(u64::MAX, |p| p.0));
    }
    for (k, pos) in &at.timelines {
        sig.push(match k {
            TimelineKey::List(n) => u64::from(*n),
            TimelineKey::Group(g) => g.0 | (1 << 63),
        });
        let mut lens = |c: &crate::show::Cue| Some(dur(c));
        let clips = crate::timeline::model::clips(show, *k, &mut lens);
        let begun = clips.iter().filter(|c| c.start <= *pos).count() as u64;
        let over = clips
            .iter()
            .filter(|c| c.len.is_some_and(|l| c.start + l < *pos))
            .count() as u64;
        sig.push(begun);
        sig.push(over);
    }
    sig
}
