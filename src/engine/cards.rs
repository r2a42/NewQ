//! In a show network, a cue whose file isn't on this computer yet (rulings
//! R13, R20): it plays all the same for its timing, with a card in its
//! picture's place ("Media transferring", or "Media not found") or, for a
//! sound, silence. About once a second the card is brought up to date; when
//! the file is here, whole and verified (`net::media::local_path`), the cue
//! takes it up where it is by then in its time, as a jump that keeps its
//! time. A partial file is never opened: only `Local::Here`'s path is.
//!
//! Alone or on the primary nothing here runs: every file is `Here`.

use super::{ActiveKind, Engine, PreparedKind, Seek};
use crate::media::ProbeState;
use crate::media::video::RgbaImage;
use crate::net::media::words::{self, Card};
use crate::net::media::{Finder, Local};
use crate::show::{CueKind, Fit, Show};
use crossbeam_channel::Receiver;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Image sequences' frames as a finder said, by its generation: (file,
/// first number, count) -> (generation, the frames' objects or what stands
/// in the way).
#[derive(Default)]
pub(super) struct SeqFrames(pub parking_lot::Mutex<std::collections::HashMap<SeqKey, SeqKept>>);

/// (pattern, first number, count).
type SeqKey = (PathBuf, u32, u32);
/// (the finder's generation, the frames' objects or what stands in the way,
/// and the answer once it is `Here`: kept, not worked out again each time).
type SeqKept = (u64, Result<Vec<PathBuf>, Local>, Option<Local>);

/// How many sequences' answers are kept (more are forgotten all at once).
const SEQ_FRAMES_KEPT: usize = 64;

/// How often a card looks again at its file.
const CARD_EVERY: Duration = Duration::from_millis(1000);

/// How far ahead of the cue's time the decoders of a file that has arrived
/// are started, to have a frame by the time the cue gets there.
const TAKE_UP_LEAD: f64 = 0.25;

/// A cue showing a card (or silence) for a file on its way.
pub(super) struct CardState {
    /// The file as the show names it.
    pub file: PathBuf,
    /// The fit its picture has once the file is here (the card is stretched).
    pub fit: Fit,
    /// What the picture on screen says (and whether it is black).
    shown: Option<(Card, bool)>,
    looked: Option<Instant>,
    pending: Option<Receiver<Result<RgbaImage, String>>>,
}

impl CardState {
    pub fn new(file: PathBuf, fit: Fit) -> CardState {
        CardState {
            file,
            fit,
            shown: None,
            looked: Some(Instant::now()),
            pending: None,
        }
    }
}

/// Draw the card for `file` on a thread.
pub(super) fn draw_on_thread(
    file: &Path,
    local: &Local,
    size: (u32, u32),
    black: bool,
) -> Receiver<Result<RgbaImage, String>> {
    let text = crate::net::store::paths::path_text(file);
    let card = words::card(&text, local).unwrap_or_else(|| Card {
        heading: "Media transferring".into(),
        name: words::file_name(&text),
        detail: String::new(),
    });
    draw_card_on_thread(card, size, black)
}

fn draw_card_on_thread(
    card: Card,
    size: (u32, u32),
    black: bool,
) -> Receiver<Result<RgbaImage, String>> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let spawned = std::thread::Builder::new()
        .name("media-card".into())
        .spawn(move || {
            let _ = tx.send(Ok(crate::net::media::card::draw(&card, size, black)));
        });
    if let Err(e) = spawned {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = tx.send(Err(format!("could not draw the card: {e}")));
        return rx;
    }
    rx
}

impl Engine {
    /// Use this finder rather than the app's (tests: a follower's engine).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_media_finder(&mut self, f: Option<Arc<dyn Finder>>) {
        self.media_finder = f.clone();
        self.probe.finder = f;
    }

    /// Where this computer has a cue's media: its file (`local_file`), or
    /// every frame of its image sequence, put together (`net::media::
    /// local_sequence`: not until all are here). The frames are asked about
    /// again only when the finder's generation changes.
    pub(super) fn local_media(&self, m: &crate::show::MediaCue) -> Local {
        let Some(seq) = m.sequence_here() else {
            return self.local_file(&m.file);
        };
        let Some(f) = self.media_finder.clone().or_else(crate::net::media::finder) else {
            return Local::Here(m.file.clone());
        };
        let generation = f.generation();
        let safe = seq.safe();
        let key = (m.file.clone(), safe.start, safe.count);
        let mut c = self.seq_frames.0.lock();
        if !c.get(&key).is_some_and(|k| k.0 == generation) {
            if c.len() >= SEQ_FRAMES_KEPT {
                c.clear();
            }
            let r = crate::net::media::frames_here(&*f, &m.file, seq);
            c.insert(key.clone(), (generation, r, None));
        }
        let Some(kept) = c.get_mut(&key) else {
            return Local::Transferring(crate::net::media::Transfer::WAITING);
        };
        if let Some(here) = &kept.2 {
            return here.clone();
        }
        let answer = crate::net::media::settle(&*f, &m.file, seq, &kept.1);
        if answer.is_here() {
            kept.2 = Some(answer.clone());
        }
        answer
    }

    /// Where this computer has the file a cue names (`net::media::local_path`).
    pub(super) fn local_file(&self, p: &Path) -> Local {
        match self.media_finder.clone().or_else(crate::net::media::finder) {
            Some(f) => f.local(p),
            None => Local::Here(p.to_path_buf()),
        }
    }

    /// The cues showing a card now, with what it says (empty for a sound's
    /// silence): for the tests and the operator's log.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn cards(&self) -> Vec<(crate::show::CueId, Option<Card>)> {
        self.active
            .iter()
            .filter_map(|a| {
                let c = a.card.as_ref()?;
                Some((a.cue_id, c.shown.as_ref().map(|s| s.0.clone())))
            })
            .collect()
    }

    /// Bring the cards up to date and take up the files that have arrived.
    pub(super) fn tend_cards(&mut self, show: &Show) {
        if !self.active.iter().any(|a| a.card.is_some()) {
            return;
        }
        let now = Instant::now();
        let black = !self.transfer_cards;
        let mut due: Vec<(
            u64,
            crate::show::CueId,
            PathBuf,
            Option<crate::show::OutputId>,
        )> = Vec::new();
        for a in &mut self.active {
            let Some(c) = a.card.as_mut() else {
                continue;
            };
            if let Some(rx) = &c.pending
                && let Ok(r) = rx.try_recv()
            {
                c.pending = None;
                if let (Ok(img), ActiveKind::Image(im)) = (r, &mut a.kind) {
                    im.image = Some(Arc::new(img));
                    im.version += 1;
                }
            }
            if a.stopping || a.seeking.is_some() || c.pending.is_some() {
                continue;
            }
            let output = match &a.kind {
                ActiveKind::Image(i) => i.output,
                _ => None,
            };
            if c.looked.is_none_or(|t| now.duration_since(t) >= CARD_EVERY) {
                due.push((a.instance, a.cue_id, c.file.clone(), output));
            }
        }
        for (instance, cue_id, file, output) in due {
            // An image sequence: here once every frame is.
            let local = match show
                .cue(cue_id)
                .and_then(|c| c.kind.file_media())
                .filter(|m| m.sequence.is_some() && m.file == file)
            {
                Some(m) => self.local_media(m),
                None => self.local_file(&file),
            };
            if local.is_here() {
                // Tried each tick until its decoders are under way.
                if !self.take_up(show, instance)
                    && let Some(c) = self.card_of(instance)
                {
                    c.looked = None;
                }
                continue;
            }
            let text = crate::net::store::paths::path_text(&file);
            let card = words::card(&text, &local);
            let size = self.output_size(output);
            let Some(a) = self.active.iter_mut().find(|a| a.instance == instance) else {
                continue;
            };
            let visual = matches!(a.kind, ActiveKind::Image(_));
            let Some(c) = a.card.as_mut() else {
                continue;
            };
            c.looked = Some(now);
            let Some(card) = card else {
                continue;
            };
            let key = (card.clone(), black);
            if c.shown.as_ref() != Some(&key) {
                c.shown = Some(key);
                if visual {
                    c.pending = Some(draw_card_on_thread(card, size, black));
                }
            }
        }
    }

    fn card_of(&mut self, instance: u64) -> Option<&mut CardState> {
        self.active
            .iter_mut()
            .find(|a| a.instance == instance)
            .and_then(|a| a.card.as_deref_mut())
    }

    /// The file of a cue showing a card is here: start its decoders where the
    /// cue will be in a moment (they are swapped in once they have a frame,
    /// the cue's time going on as it was). False if it must wait (its file
    /// is still being read).
    fn take_up(&mut self, show: &Show, instance: u64) -> bool {
        let Some(a) = self.active.iter().find(|a| a.instance == instance) else {
            return true;
        };
        let Some(cue) = show.cue(a.cue_id).cloned() else {
            return true;
        };
        let Some(m) = cue.kind.file_media() else {
            return true;
        };
        let ff = self.ff.clone();
        let read = m.probe_file();
        let state = match self.probe.get_urgent(ff.as_ref(), &read) {
            ProbeState::Ready(info) => Ok(m.as_read(info)),
            ProbeState::Failed(e) => Err(Some(e.clone())),
            ProbeState::Pending => Err(None),
        };
        let info = match state {
            Ok(info) if self.probe.read_here(&read) => info,
            Err(Some(e)) => {
                self.problem(format!("Cue {} ({}): {e}", cue.number, cue.name));
                if let Some(c) = self.card_of(instance) {
                    c.looked = Some(Instant::now());
                }
                return true;
            }
            _ => return false,
        };
        let (elapsed, lead, duration) = (a.elapsed, a.lead, a.duration);
        let shift = if self.paused {
            elapsed
        } else {
            elapsed + TAKE_UP_LEAD
        };
        // Nearly over: the card sees it out.
        if duration.is_some_and(|d| shift >= d - 0.05) {
            if let Some(c) = self.card_of(instance) {
                c.looked = Some(Instant::now() + Duration::from_secs(3600));
            }
            return true;
        }
        let (shift, lead) = if matches!(cue.kind, CueKind::Image(_)) {
            (0.0, 0.0)
        } else {
            (shift, lead)
        };
        let p = match self.prepare_from(&cue, &info, shift, lead) {
            Ok(p) => p,
            Err(e) => {
                self.problem(format!("Cue {} ({}): {e}", cue.number, cue.name));
                if let Some(c) = self.card_of(instance) {
                    c.looked = Some(Instant::now());
                }
                return true;
            }
        };
        log::info!(
            "cue {} ({}): its file has arrived and is taken up at {shift:.2} s",
            cue.number,
            cue.name
        );
        let Some(a) = self.active.iter_mut().find(|a| a.instance == instance) else {
            return true;
        };
        match p.kind {
            PreparedKind::Image(loader) => {
                if let ActiveKind::Image(im) = &mut a.kind {
                    im.loader = Some(loader);
                    if let Some(c) = &a.card {
                        im.fit = c.fit;
                    }
                }
                a.card = None;
            }
            PreparedKind::Video { player, voice } => {
                a.seeking = Some(Seek {
                    player: Some(player),
                    voice,
                    base: shift,
                    file_from: p.file_from,
                    spawned_at: Instant::now(),
                    duration: None,
                    keep_time: true,
                });
                a.pass_len = p.pass_len;
                a.speed = p.speed;
            }
            PreparedKind::Audio(voice) => {
                a.seeking = Some(Seek {
                    player: None,
                    voice: Some(voice),
                    base: shift,
                    file_from: p.file_from,
                    spawned_at: Instant::now(),
                    duration: None,
                    keep_time: true,
                });
                a.pass_len = p.pass_len;
                a.speed = p.speed;
            }
            // Gone again meanwhile (a new version): the card stays.
            PreparedKind::Card(_)
            | PreparedKind::Silent
            | PreparedKind::Elsewhere
            | PreparedKind::Text(_)
            | PreparedKind::Shader(_) => {}
        }
        true
    }
}

#[cfg(test)]
#[path = "cards_tests.rs"]
mod tests;
