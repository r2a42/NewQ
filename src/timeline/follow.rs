//! A timeline that follows timecode (`FollowTimecode`): where its clock
//! should be, and how to get it there without the picture jumping.
//!
//! - The code's place now is read from the least-delayed of the frames heard
//!   in the last `WINDOW` (each frame is late by however long it took to reach
//!   the engine's tick; the least late is the truest), run on at speed 1 since.
//!   So jitter in when frames arrive moves nothing.
//! - Further than `JUMP` from it, the clock jumps there (a seek: the clips
//!   alive there are cued and let go together), once, and no second jump comes
//!   for `JUMP_HOLD`. While the jump's clips are got ready the code runs on: on
//!   the first tick the clock runs from its new place (its `mark` changed), it
//!   is moved on at once by what the code ran on meanwhile (`CATCH_UP` at
//!   most), as a run anchored to a show network's clock catches up.
//! - Nearer, the clock is slewed: it runs a little faster or slower (within
//!   `MAX_SLEW`), by how far off it is and how long it has been off, so a code
//!   running a few percent fast or slow is followed smoothly.
//! - When the code stops, the clock runs on at speed 1 for the freewheel, then
//!   `Steer::Lost` (the engine pauses it or lets it carry on).
//! - The code starting (or coming back after it was lost) starts the clock
//!   where it says, once the code has reached the timeline's 0. The code going
//!   back to before the timeline's 0 while it runs stops it (`Steer::Before`),
//!   to start again when the code reaches its 0.
//! - A Stop by hand while the code runs is left alone until the code stops and
//!   starts again, or jumps (a locate).
//!
//! Time here is the engine's own (the sum of its ticks), so tests own it.

use super::FollowTimecode;
use crate::timecode::SOURCE_SILENCE;
use std::collections::VecDeque;

/// Further than this from the code (seconds), the clock jumps.
pub const JUMP: f64 = 0.5;
/// The clock is slewed to within this of speed 1 (0.15: 0.85 to 1.15).
pub const MAX_SLEW: f64 = 0.15;
/// After a jump, how long before another (seconds).
const JUMP_HOLD: f64 = 2.0;
/// A clock just placed is moved on at once by up to this (seconds): what the
/// code ran on while its clips were got ready (the engine gives that up to 2 s)
/// and while a show network's command waited for its time.
const CATCH_UP: f64 = 3.0;
/// Frames heard this long ago or less are weighed (seconds).
const WINDOW: f64 = 0.25;
/// How hard the slew pulls by how far off the clock is (per second), and by
/// how long it has been off.
const KP: f64 = 1.5;
const KI: f64 = 0.6;

/// What the clock is to do this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Steer {
    /// Nothing: no code to follow, and nothing to do about it.
    Idle,
    /// The code has started (or come back): run from here.
    Start(f64),
    /// The clock is too far from the code: jump here and run on.
    Jump(f64),
    /// Move at this speed this tick (1: with the show's time). Just after a
    /// start or a jump it can be much more than 1 for one tick (a catch-up).
    Rate(f64),
    /// The code has gone back to before the timeline's 0: stop, to start
    /// again when the code reaches it.
    Before,
    /// The code has been gone longer than the freewheel.
    Lost,
}

/// Where a run's clock is, for `Chase::steer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    /// Its place (seconds) as it was at the last tick.
    pub pos: f64,
    /// Changes each time the run is put at a new place (the engine's
    /// `RunView::mark`): a start or a jump has been made.
    pub mark: u64,
    /// It runs by a shared clock (a show network's): its anchor keeps it to
    /// the time while it cues, and moving that anchor moves every computer.
    pub anchored: bool,
}

/// One timeline's following of the code.
#[derive(Debug, Default)]
pub struct Chase {
    /// The engine's time: the sum of its ticks.
    now: f64,
    /// Frames heard: when (by `now`) and the code's seconds then.
    heard: VecDeque<(f64, f64)>,
    /// The last code heard, and when.
    last: Option<(f64, f64)>,
    /// The slew's memory of how long the clock has been off.
    integral: f64,
    /// It has followed this code (started it, or found it running).
    rolling: bool,
    jumped_at: Option<f64>,
    /// A start or jump asked for, and the run's mark when it was: the first
    /// tick with another mark catches up.
    sent: Option<Option<u64>>,
    /// The code jumped since it was last followed (a locate).
    relocated: bool,
}

impl Chase {
    /// Time moves on by `dt`; `code` is where the timeline's clock is at the
    /// last code heard (`FollowTimecode::clock_at`) and how long ago it was
    /// heard, None while there is none.
    pub fn hear(&mut self, dt: f64, code: Option<(f64, f64)>) {
        if dt.is_finite() {
            self.now += dt.max(0.0);
        }
        if let Some((secs, age)) = code
            && secs.is_finite()
            && self.last.is_none_or(|l| l.1 != secs)
        {
            let at = self.now - if age.is_finite() { age.max(0.0) } else { 0.0 };
            // A frame far from where the code was going: it jumped, so what
            // was heard before it says nothing now.
            if self
                .code_now()
                .is_some_and(|c| (c - (self.now - at) - secs).abs() > JUMP)
            {
                self.heard.clear();
                self.relocated = true;
            }
            self.heard.push_back((at, secs));
            self.last = Some((at, secs));
        }
        while self.heard.len() > 1 && self.heard.front().is_some_and(|f| f.0 < self.now - WINDOW) {
            self.heard.pop_front();
        }
    }

    /// Where the code is now: the least-delayed frame of the last `WINDOW`,
    /// run on at speed 1 since.
    pub fn code_now(&self) -> Option<f64> {
        self.heard
            .iter()
            .map(|(at, secs)| secs - at)
            .max_by(f64::total_cmp)
            .map(|d| d + self.now)
    }

    /// How long since the last frame was heard.
    pub fn silent_for(&self) -> Option<f64> {
        self.last.map(|l| self.now - l.0)
    }

    /// What the clock is to do: `clock` is the run's while it runs (None while
    /// it doesn't: stopped, paused, or getting a start's or jump's clips
    /// ready), `dt` this tick's time, by which it is about to move on (times
    /// the rate returned).
    pub fn steer(&mut self, clock: Option<Clock>, f: &FollowTimecode, dt: f64) -> Steer {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let live = self.silent_for().is_some_and(|s| s < SOURCE_SILENCE);
        let Some(code) = self.code_now().filter(|_| live) else {
            if !self.rolling {
                return Steer::Idle;
            }
            let freewheel = if f.freewheel.is_finite() {
                f.freewheel.max(0.0)
            } else {
                0.0
            };
            if self.silent_for().is_some_and(|s| s < freewheel) && clock.is_some() {
                return Steer::Rate(1.0);
            }
            self.forget();
            return Steer::Lost;
        };
        let target = code;
        let Some(Clock {
            pos,
            mark,
            anchored,
        }) = clock
        else {
            if self.relocated {
                self.rolling = false;
            }
            if self.rolling || target < 0.0 {
                return Steer::Idle;
            }
            return self.send(Steer::Start(target), None);
        };
        self.relocated = false;
        // Before the timeline's 0: back to its start, once, to wait there.
        if target < 0.0 {
            if !self.rolling {
                return Steer::Idle;
            }
            self.rolling = false;
            self.sent = None;
            return Steer::Before;
        }
        self.rolling = true;
        // The code is where it is at this tick; the clock is where it was at
        // the last, and is about to be moved on by this tick's step.
        let err = target - (pos + dt);
        // The first tick after a start or jump: what the code ran on while it
        // was made up at once. (A tick of no time can't move it: the catch-up
        // waits for one that can. A run by a shared clock has run on by its
        // anchor while it cued, so it has nothing to catch up, and moving its
        // anchor at once would jump every computer's picture uncommanded, R21:
        // what is left is a jump, commanded, or the slew.)
        // Only a start or jump of the last `CATCH_UP` is caught up: one
        // older (a run stopped by hand while it cued, and put somewhere much
        // later) is not moved at once.
        let recent = self.jumped_at.is_some_and(|j| self.now - j <= CATCH_UP);
        if let Some(was) = self.sent
            && was != Some(mark)
        {
            if dt <= 0.0 && recent {
                return Steer::Rate(1.0);
            }
            self.sent = None;
            if err > 0.0 && err < CATCH_UP && !anchored && recent {
                return Steer::Rate(1.0 + err / dt);
            }
        }
        let held = self.jumped_at.is_some_and(|j| self.now - j < JUMP_HOLD);
        if err.abs() > JUMP && !held {
            return self.send(Steer::Jump(target), Some(mark));
        }
        // The memory only gathers while the slew isn't at its limit (else a
        // long catch-up would be overshot by as much again).
        let most = MAX_SLEW / KI;
        // (Bounds of constants: never inverted.)
        let gathered = (self.integral + err * dt).clamp(-most, most);
        let rate = 1.0 + KP * err + KI * gathered;
        if (rate - 1.0).abs() <= MAX_SLEW {
            self.integral = gathered;
            return Steer::Rate(rate);
        }
        let rate = 1.0 + KP * err + KI * self.integral;
        Steer::Rate(rate.clamp(1.0 - MAX_SLEW, 1.0 + MAX_SLEW))
    }

    /// The start or jump `steer` asked for was not made (past the
    /// timeline's end): nothing is to be caught up when the run is next put
    /// somewhere, by hand or otherwise.
    pub fn not_made(&mut self) {
        self.sent = None;
    }

    /// A start or a jump: remembered, so the next ones wait and the first
    /// tick from the new place catches up.
    fn send(&mut self, s: Steer, mark: Option<u64>) -> Steer {
        self.rolling = true;
        self.relocated = false;
        self.integral = 0.0;
        self.jumped_at = Some(self.now);
        self.sent = Some(mark);
        s
    }

    /// The code is gone: start afresh when it comes back.
    fn forget(&mut self) {
        self.heard.clear();
        self.last = None;
        self.integral = 0.0;
        self.rolling = false;
        self.jumped_at = None;
        self.sent = None;
        self.relocated = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A code source sending `fps` frames a second at `speed`, from `start`
    /// seconds, heard by a 60 Hz tick; each frame arrives late by a
    /// pseudo-random 0..`jitter` seconds. The clock follows what `steer` says
    /// (a jump or start puts it there; a rate moves it by rate × dt), as the
    /// engine does: a start or jump first waits `lead` (a show network's
    /// command waiting for its time; the old clock runs on meanwhile), then
    /// `cue` (its clips got ready; not steered), then the clock is let go
    /// from there with a new mark.
    struct Rig {
        chase: Chase,
        f: FollowTimecode,
        clock: Option<f64>,
        t: f64,
        code: f64,
        speed: f64,
        fps: f64,
        jitter: f64,
        seed: u64,
        /// Frames sent and not heard yet: (arrives at, code).
        flying: VecDeque<(f64, f64)>,
        last: Option<(f64, f64)>,
        next_frame: f64,
        sending: bool,
        said: Vec<Steer>,
        mark: u64,
        lead: f64,
        cue: f64,
        /// The run is by a shared clock (it catches up by its anchor).
        anchored: bool,
        /// A start or jump under way: where to, and the lead and cueing left.
        placing: Option<(f64, f64, f64)>,
    }

    const DT: f64 = 1.0 / 60.0;

    impl Rig {
        fn new(start: f64, f: FollowTimecode) -> Rig {
            Rig {
                chase: Chase::default(),
                f,
                clock: None,
                t: 0.0,
                code: start,
                speed: 1.0,
                fps: 25.0,
                jitter: 0.0,
                seed: 0x9e37_79b9_7f4a_7c15,
                flying: VecDeque::new(),
                last: None,
                next_frame: 0.0,
                sending: true,
                said: Vec::new(),
                mark: 0,
                lead: 0.0,
                cue: 0.0,
                anchored: false,
                placing: None,
            }
        }

        fn random(&mut self) -> f64 {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            (self.seed >> 11) as f64 / (1u64 << 53) as f64
        }

        fn tick(&mut self) -> Steer {
            self.t += DT;
            self.code += DT * self.speed;
            while self.sending && self.next_frame <= self.t {
                let late = self.random() * self.jitter;
                let code = self.code - (self.t - self.next_frame) * self.speed;
                self.flying.push_back((self.next_frame + late, code));
                self.next_frame += 1.0 / self.fps;
            }
            // What has arrived by now; the newest is what the engine holds.
            let mut got = None;
            self.flying.retain(|(at, c)| {
                if *at <= self.t {
                    got = Some((*at, *c));
                    false
                } else {
                    true
                }
            });
            if let Some(g) = got {
                self.last = Some(g);
            }
            let heard = self.last.map(|(at, c)| (c, self.t - at));
            // (The rig's code is in seconds at 25 fps, where the clock's
            // seconds are real ones: its timeline's clock is code + offset.)
            let heard = heard
                .filter(|h| h.1 < SOURCE_SILENCE)
                .map(|(c, age)| (c + self.f.offset, age));
            self.chase.hear(DT, heard);
            if let Some((at, lead, cue)) = self.placing {
                if lead > 0.0 {
                    self.placing = Some((at, lead - DT, cue));
                } else {
                    if cue > 0.0 {
                        self.placing = Some((at, 0.0, cue - DT));
                    } else {
                        // Let go, and stepped once at speed 1.
                        self.placing = None;
                        self.clock = Some(at + DT);
                        self.mark += 1;
                    }
                    self.said.push(Steer::Idle);
                    return Steer::Idle;
                }
            }
            let clock = self.clock.map(|pos| Clock {
                pos,
                mark: self.mark,
                anchored: self.anchored,
            });
            let s = self.chase.steer(clock, &self.f, DT);
            match s {
                Steer::Start(p) | Steer::Jump(p) => {
                    if self.lead > 0.0 || self.cue > 0.0 {
                        self.placing = Some((p, self.lead, self.cue));
                    } else {
                        self.clock = Some(p);
                        self.mark += 1;
                    }
                }
                Steer::Rate(r) => {
                    if let Some(c) = &mut self.clock {
                        *c += r * DT;
                    }
                }
                Steer::Before => {
                    self.clock = None;
                    self.mark += 1;
                }
                Steer::Lost => {
                    if self.f.then.is_stop() {
                        self.clock = None;
                    }
                }
                Steer::Idle => {}
            }
            self.said.push(s);
            s
        }

        fn run(&mut self, secs: f64) {
            for _ in 0..(secs / DT).round() as usize {
                self.tick();
            }
        }
    }

    fn jumps(said: &[Steer]) -> usize {
        said.iter()
            .filter(|s| matches!(s, Steer::Jump(_) | Steer::Start(_)))
            .count()
    }

    #[test]
    fn the_code_starts_the_clock_at_code_plus_offset_once_it_reaches_zero() {
        let mut r = Rig::new(
            3599.0,
            FollowTimecode {
                offset: -3600.0,
                ..FollowTimecode::default()
            },
        );
        r.run(0.9);
        assert_eq!(r.clock, None, "the code is before the timeline's 0");
        r.run(0.3);
        let Some(Steer::Start(at)) = r.said.iter().find(|s| matches!(s, Steer::Start(_))) else {
            panic!("never started: {:?}", r.said.last())
        };
        assert!((0.0..0.1).contains(at), "started at {at}");
        r.run(5.0);
        assert_eq!(jumps(&r.said), 1);
        let off = r.clock.unwrap() - (r.code - 3600.0);
        assert!(off.abs() < 0.01, "{off}");
    }

    #[test]
    fn jitter_moves_nothing_and_the_clock_runs_smoothly() {
        let mut r = Rig::new(10.0, FollowTimecode::default());
        r.jitter = 0.03;
        r.run(3.0);
        let start = r.said.len();
        let mut before = r.clock.unwrap();
        for _ in 0..600 {
            r.tick();
            let now = r.clock.unwrap();
            let step = (now - before) / DT;
            // Never a jump; within the slew's bounds every tick.
            assert!(
                (1.0 - MAX_SLEW - 1e-9..=1.0 + MAX_SLEW + 1e-9).contains(&step),
                "a step of {step}×"
            );
            before = now;
        }
        assert_eq!(jumps(&r.said[start..]), 0);
        // Within a frame of the code (frames come up to 30 ms late; the
        // least-late of a quarter second is nearly on time).
        assert!(
            (r.clock.unwrap() - r.code).abs() < 0.04,
            "{} vs {}",
            r.clock.unwrap(),
            r.code
        );
    }

    #[test]
    fn a_code_a_few_percent_off_speed_is_followed_without_jumps() {
        for speed in [0.95, 1.05, 0.999] {
            let mut r = Rig::new(100.0, FollowTimecode::default());
            r.speed = speed;
            r.jitter = 0.01;
            r.run(20.0);
            assert_eq!(jumps(&r.said), 1, "only the start at {speed}");
            let off = r.clock.unwrap() - r.code;
            assert!(off.abs() < 0.03, "{off} s off at {speed}×");
        }
    }

    #[test]
    fn a_jump_in_the_code_is_one_jump_of_the_clock() {
        let mut r = Rig::new(10.0, FollowTimecode::default());
        r.run(3.0);
        r.code += 30.0;
        r.run(3.0);
        assert_eq!(jumps(&r.said), 2, "{:?}", r.said);
        let off = r.clock.unwrap() - r.code;
        assert!(off.abs() < 0.02, "{off}");
        // A small step (a few frames) is slewed, not jumped.
        r.code += 0.2;
        r.run(4.0);
        assert_eq!(jumps(&r.said), 2);
        let off = r.clock.unwrap() - r.code;
        assert!(off.abs() < 0.02, "{off}");
    }

    #[test]
    fn when_the_code_stops_the_clock_freewheels_then_pauses_or_carries_on() {
        for then in super::super::CodeStops::ALL {
            let mut r = Rig::new(
                10.0,
                FollowTimecode {
                    then,
                    ..FollowTimecode::default()
                },
            );
            r.run(2.0);
            r.sending = false;
            let stopped = r.t;
            let mut lost_at = None;
            for _ in 0..400 {
                if r.tick() == Steer::Lost {
                    assert!(lost_at.is_none(), "lost once");
                    lost_at = Some(r.t);
                }
                if lost_at.is_none() {
                    assert!(r.clock.is_some(), "freewheeling");
                }
            }
            let lost = lost_at.expect("lost");
            // Two seconds after the last frame heard (within a frame).
            assert!(
                (lost - stopped - 2.0).abs() < 0.05,
                "lost after {}",
                lost - stopped
            );
            assert_eq!(r.clock.is_none(), then.is_stop());
            // The code coming back starts it again where it says.
            r.sending = true;
            r.next_frame = r.t;
            r.code = 50.0;
            r.run(1.0);
            assert!((r.clock.unwrap() - r.code).abs() < 0.05);
        }
    }

    #[test]
    fn a_clock_stopped_by_hand_while_the_code_runs_stays_stopped() {
        let mut r = Rig::new(10.0, FollowTimecode::default());
        r.run(1.0);
        r.clock = None;
        r.run(3.0);
        assert_eq!(r.clock, None);
        assert_eq!(jumps(&r.said), 1);
    }

    #[test]
    fn a_jump_whose_clips_take_a_while_is_caught_up_once_and_then_smooth() {
        for (lead, cue) in [(0.0, 0.3), (0.4, 1.5), (0.3, 0.0), (0.0, 1.9)] {
            let mut r = Rig::new(10.0, FollowTimecode::default());
            r.lead = lead;
            r.cue = cue;
            r.run(3.0);
            r.code += 30.0;
            r.run(4.0);
            assert_eq!(jumps(&r.said), 2, "lead {lead}, cueing {cue}: {:?}", r.said);
            let off = r.clock.unwrap() - r.code;
            assert!(
                off.abs() < 0.02,
                "{off} off after lead {lead}, cueing {cue}"
            );
            // Then every step is within the slew.
            let mut before = r.clock.unwrap();
            for _ in 0..120 {
                r.tick();
                let step = (r.clock.unwrap() - before) / DT;
                assert!(
                    (1.0 - MAX_SLEW - 1e-9..=1.0 + MAX_SLEW + 1e-9).contains(&step),
                    "{step}"
                );
                before = r.clock.unwrap();
            }
        }
    }

    #[test]
    fn a_start_whose_clips_take_a_while_is_caught_up() {
        let mut r = Rig::new(20.0, FollowTimecode::default());
        r.lead = 0.2;
        r.cue = 0.8;
        r.run(3.0);
        assert_eq!(jumps(&r.said), 1, "{:?}", r.said);
        let off = r.clock.unwrap() - r.code;
        assert!(off.abs() < 0.02, "{off}");
    }

    #[test]
    fn the_code_going_back_before_the_start_waits_there_once() {
        let mut r = Rig::new(
            3602.0,
            FollowTimecode {
                offset: -3600.0,
                ..FollowTimecode::default()
            },
        );
        r.cue = 0.2;
        r.run(3.0);
        assert!(r.clock.is_some());
        // Back to 00:59:50: before the timeline's 0.
        r.code = 3590.0;
        r.run(8.0);
        let befores = r.said.iter().filter(|s| **s == Steer::Before).count();
        assert_eq!(befores, 1, "{:?}", r.said);
        assert_eq!(jumps(&r.said), 1, "only the first start so far");
        assert_eq!(r.clock, None, "waiting at the start");
        // The code reaches 01:00:00: it starts from there, once.
        r.run(3.0);
        assert_eq!(jumps(&r.said), 2);
        let off = r.clock.unwrap() - (r.code - 3600.0);
        assert!(off.abs() < 0.02, "{off}");
    }

    #[test]
    fn a_locate_starts_a_clock_stopped_by_hand_or_at_its_end() {
        let mut r = Rig::new(10.0, FollowTimecode::default());
        r.run(1.0);
        r.clock = None;
        r.run(1.0);
        assert_eq!(r.clock, None);
        // The desk locates back to 5 s and plays: that is a new start.
        r.code = 5.0;
        r.run(1.0);
        assert_eq!(jumps(&r.said), 2, "{:?}", r.said);
        assert!((r.clock.unwrap() - r.code).abs() < 0.02);
    }

    /// A chase that has asked for a start at the code (10 s), then heard the
    /// code run on for `cueing` seconds while the run got its clips ready.
    fn started_and_cued(cueing: f64) -> Chase {
        let mut c = Chase::default();
        let f = FollowTimecode::default();
        c.hear(DT, Some((10.0, 0.0)));
        assert_eq!(c.steer(None, &f, DT), Steer::Start(10.0));
        let ticks = (cueing / DT).round() as usize;
        for i in 1..=ticks {
            c.hear(DT, Some((10.0 + i as f64 * DT, 0.0)));
        }
        c
    }

    fn clock(pos: f64, mark: u64, anchored: bool) -> Option<Clock> {
        Some(Clock {
            pos,
            mark,
            anchored,
        })
    }

    #[test]
    fn a_tick_of_no_time_keeps_the_catch_up_for_the_next() {
        let f = FollowTimecode::default();
        let mut c = started_and_cued(0.3);
        // Let go at 10 s (a new mark), first on a tick of no time.
        let first = c.steer(clock(10.0, 1, false), &f, 0.0);
        assert_eq!(first, Steer::Rate(1.0));
        // The next tick that moves catches up what the code ran on, at once.
        c.hear(DT, Some((10.3 + DT, 0.0)));
        let Steer::Rate(r) = c.steer(clock(10.0, 1, false), &f, DT) else {
            panic!("no rate");
        };
        let moved = r * DT;
        assert!((moved - (0.3 + DT)).abs() < 1e-9, "moved {moved}");
    }

    #[test]
    fn a_start_not_made_leaves_nothing_to_catch_up() {
        let f = FollowTimecode::default();
        let mut c = started_and_cued(0.3);
        // Past the timeline's end, say: the engine made no start.
        c.not_made();
        // Later the run is put at 10 s by hand (a new mark): followed by the
        // slew, not moved at once.
        c.hear(DT, Some((10.3 + DT, 0.0)));
        let s = c.steer(clock(10.0, 7, false), &f, DT);
        assert!(
            matches!(s, Steer::Rate(r) if (r - 1.0).abs() <= MAX_SLEW + 1e-9),
            "{s:?}"
        );
    }

    #[test]
    fn a_start_long_ago_is_not_caught_up() {
        // Stopped by hand while it cued, say, and put somewhere by hand five
        // seconds later: followed by the slew, not moved at once.
        let f = FollowTimecode::default();
        let mut c = started_and_cued(5.0);
        c.hear(DT, Some((15.0 + DT, 0.0)));
        let s = c.steer(clock(14.8, 3, false), &f, DT);
        assert!(
            matches!(s, Steer::Rate(r) if (r - 1.0).abs() <= MAX_SLEW + 1e-9),
            "{s:?}"
        );
    }

    #[test]
    fn a_run_by_a_shared_clock_is_never_caught_up_at_once() {
        // Its anchor has kept it to the time while it cued; moving the anchor
        // at once would jump every computer's picture, uncommanded (R21).
        let f = FollowTimecode::default();
        let mut c = started_and_cued(0.3);
        c.hear(DT, Some((10.3 + DT, 0.0)));
        let s = c.steer(clock(10.0, 1, true), &f, DT);
        assert!(
            matches!(s, Steer::Rate(r) if (r - 1.0).abs() <= MAX_SLEW + 1e-9),
            "{s:?}"
        );
        // Unanchored, the same tick catches up.
        let mut c = started_and_cued(0.3);
        c.hear(DT, Some((10.3 + DT, 0.0)));
        let s = c.steer(clock(10.0, 1, false), &f, DT);
        assert!(matches!(s, Steer::Rate(r) if r > 2.0), "{s:?}");
    }
}
