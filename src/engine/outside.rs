//! Values set from outside (an OSC message, a MIDI fader) on a cue that is
//! playing: each playing instance glides to the new value over `GLIDE`, so a
//! fader moved in steps makes no zipper noise in a sound and no jumps in a
//! picture. The tick asks `level`, `opacity` and `geometry` for each instance.
//!
//! A glide that `keeps` (the stored cue was not changed: Show mode) holds its
//! value until the instance ends; one that doesn't is let go when it gets
//! there, since the stored cue then says the same.
//!
//! Against fades (`put`): a value under a ramp (its fade-in, a fade cue) has
//! the ramp retargeted, so it ends where the fader is; one a fade cue left
//! (faded, or its geometry taken over) moves the fade's own value; one fading
//! out takes nothing (and says so). A fade cue that takes a value lets go of
//! what was set from outside (`Glides::let_go`), so its move is seen.
//!
//! In a show network the primary tells its followers (`outside_now`, the
//! heartbeat's `outside`), and each glides there by its own clock
//! (`outside_follow`, R21); a computer that joins late has them too. A
//! follower sets nothing from outside itself. While the show is paused a
//! glide stands where it is, and goes on with the show.

use super::{ActiveCue, ActiveKind, Engine, NetMode, Param};
use crate::net::play::OutsideNow;
use crate::show::{CueId, Curve, LayerTransform, Show, ValueTarget};
use std::collections::HashMap;

/// How long a playing cue takes to get to a value set from outside. 50 ms is
/// below what an eye or ear takes as a lag (a fader on a desk is read at 20 to
/// 100 times a second, so its steps run into each other), and long enough
/// that a level step is a short ramp, not a click: it spans a few of the
/// audio device's buffers and two or three frames of a picture.
pub const GLIDE: f64 = 0.05;

/// A value set from outside without holding (the stored cue was changed) is
/// told to the followers until their show has the edit
/// (`Engine::outside_delivered`), and at least this long: by then the edit is
/// in the show the primary compares with theirs (it is looked at every
/// quarter second, and at once after a set).
pub const LINGER: f64 = 1.0;

/// A follower lets go of a value the primary no longer tells, that its show
/// doesn't say yet, after this long (seconds of shared time): the primary's
/// edit was undone, or its show never came. Counted in time, not in
/// messages, which come as often as a fader moves.
pub const MISSED_FOR: f64 = 2.0;

/// A follower's instance is the primary's when their anchors (the shared
/// time each one's time was 0) are this close: the commands place them
/// within a frame or two.
const SAME_INSTANCE: f64 = 0.1;

/// Which of a playing cue's values: `Scale` is set as both of its axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Axis {
    Level,
    Opacity,
    X,
    Y,
    ScaleX,
    ScaleY,
}

fn axes(t: ValueTarget) -> &'static [Axis] {
    match t {
        ValueTarget::Level => &[Axis::Level],
        ValueTarget::Opacity => &[Axis::Opacity],
        ValueTarget::X => &[Axis::X],
        ValueTarget::Y => &[Axis::Y],
        ValueTarget::Scale => &[Axis::ScaleX, Axis::ScaleY],
        ValueTarget::ScaleX => &[Axis::ScaleX],
        ValueTarget::ScaleY => &[Axis::ScaleY],
        ValueTarget::Other(_) => &[],
    }
}

fn target_of(axis: Axis) -> ValueTarget {
    match axis {
        Axis::Level => ValueTarget::Level,
        Axis::Opacity => ValueTarget::Opacity,
        Axis::X => ValueTarget::X,
        Axis::Y => ValueTarget::Y,
        Axis::ScaleX => ValueTarget::ScaleX,
        Axis::ScaleY => ValueTarget::ScaleY,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Glide {
    from: f32,
    to: f32,
    /// Seconds into it.
    t: f64,
    /// Held once there (the stored cue says something else).
    keep: bool,
}

impl Glide {
    fn value(&self) -> f32 {
        let k = (self.t / GLIDE).clamp(0.0, 1.0) as f32;
        self.from + (self.to - self.from) * k
    }
    fn done(&self) -> bool {
        self.t >= GLIDE
    }
}

/// What was set from outside on an instance, for the heartbeat.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Told {
    to: f32,
    keep: bool,
    /// Seconds since it was set.
    age: f64,
}

/// Whether the followers have the show with every edit made so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Delivery {
    /// Alone, or every follower has the primary's show.
    #[default]
    Delivered,
    Waiting,
}

/// What a follower took from the primary's heartbeat.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Heard {
    to: f32,
    keep: bool,
    /// The shared time it was last missing from what the primary told
    /// (None: told the last time).
    missing_since: Option<f64>,
}

/// The glides of every playing instance, by instance.
#[derive(Default)]
pub struct Glides {
    by: HashMap<(u64, Axis), Glide>,
    /// The primary's (or a computer alone): what to tell the followers.
    told: HashMap<(u64, Axis), Told>,
    /// A follower's: what the primary told.
    heard: HashMap<(u64, Axis), Heard>,
    /// The primary's: whether its followers have its edits yet.
    delivery: Delivery,
}

impl Glides {
    /// Move them on by `dt`; let go of those done that don't keep, and of
    /// those whose instance is gone.
    pub(super) fn step(&mut self, dt: f64, live: &[u64]) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.by.retain(|(instance, _), g| {
            g.t += dt;
            live.contains(instance) && (g.keep || !g.done())
        });
        let waiting = self.delivery == Delivery::Waiting;
        self.told.retain(|(instance, _), t| {
            t.age += dt;
            live.contains(instance) && (t.keep || waiting || t.age < LINGER)
        });
        self.heard
            .retain(|(instance, _), _| live.contains(instance));
    }

    pub(super) fn is_empty(&self) -> bool {
        self.by.is_empty() && self.told.is_empty() && self.heard.is_empty()
    }

    fn get(&self, instance: u64, axis: Axis) -> Option<f32> {
        self.by.get(&(instance, axis)).map(Glide::value)
    }

    /// A sound's level now, if one was set from outside.
    pub(super) fn level(&self, instance: u64) -> Option<f32> {
        self.get(instance, Axis::Level)
    }

    pub(super) fn opacity(&self, instance: u64) -> Option<f32> {
        self.get(instance, Axis::Opacity)
    }

    /// `base` with the position and scale set from outside.
    pub(super) fn geometry(&self, instance: u64, base: LayerTransform) -> LayerTransform {
        if self.by.is_empty() {
            return base;
        }
        LayerTransform {
            x: self.get(instance, Axis::X).unwrap_or(base.x),
            y: self.get(instance, Axis::Y).unwrap_or(base.y),
            scale_x: self.get(instance, Axis::ScaleX).unwrap_or(base.scale_x),
            scale_y: self.get(instance, Axis::ScaleY).unwrap_or(base.scale_y),
            ..base
        }
    }

    /// A fade cue took these values of `instance` over: what was set from
    /// outside lets go of them, so the fade (and a later one) moves them.
    pub(super) fn let_go(&mut self, instance: u64, targets: &[ValueTarget]) {
        for t in targets {
            for axis in axes(*t) {
                self.by.remove(&(instance, *axis));
                self.told.remove(&(instance, *axis));
                self.heard.remove(&(instance, *axis));
            }
        }
    }

    /// Whether any is still on its way. (The main loop needs no telling: a
    /// glide is on a playing cue, which keeps it ticking.)
    #[cfg(test)]
    fn moving(&self) -> bool {
        self.by.values().any(|g| !g.done())
    }
}

/// Retarget a ramp under way to end at `to`, from where it is now, in the
/// time it had left (at least `GLIDE`): a fader moved during a fade lands
/// where the fader is when the fade ends, and nothing jumps.
fn retarget(p: &mut Param, to: f32) {
    let left = p.left().max(GLIDE);
    let now = p.value;
    if let Some(r) = &mut p.ramp {
        r.from = now;
        r.to = to;
        r.duration = left;
        r.t = 0.0;
    }
}

/// Move one value of one playing instance to `to`. Where a fade has it (a
/// ramp under way: its fade-in, a fade cue), the ramp is retargeted; where a
/// fade cue left it (faded, or its geometry taken over), the fade's own
/// value moves, and keeps there; else it glides (`GLIDE`), held with `keep`.
/// False for an instance fading out, or a value it hasn't: never seen.
fn put(a: &mut ActiveCue, glides: &mut Glides, axis: Axis, to: f32, keep: bool) -> bool {
    if a.stopping || a.auto_faded {
        return false;
    }
    let key = (a.instance, axis);
    let shown = match &a.kind {
        ActiveKind::Video(v) => Some(v.transform),
        ActiveKind::Image(i) => Some(i.transform),
        _ => None,
    };
    let from = match axis {
        Axis::Level | Axis::Opacity => {
            let faded = a.faded;
            let p = if axis == Axis::Level {
                &mut a.volume
            } else {
                &mut a.opacity
            };
            if p.ramping() {
                retarget(p, to);
                // Once the ramp is over the cue's own value is shown again,
                // unless held: it says another.
                if keep && !faded {
                    glides.by.insert(
                        key,
                        Glide {
                            from: to,
                            to,
                            t: GLIDE,
                            keep,
                        },
                    );
                } else {
                    glides.by.remove(&key);
                }
                return true;
            }
            if faded {
                glides.by.remove(&key);
                p.ramp_to(to, GLIDE, Curve::Linear);
                return true;
            }
            p.value
        }
        Axis::X | Axis::Y | Axis::ScaleX | Axis::ScaleY => {
            if let Some(lt) = &mut a.live_transform {
                let p = match axis {
                    Axis::X => &mut lt.x,
                    Axis::Y => &mut lt.y,
                    Axis::ScaleX => &mut lt.scale_x,
                    _ => &mut lt.scale_y,
                };
                if p.ramping() {
                    retarget(p, to);
                } else {
                    p.ramp_to(to, GLIDE, Curve::Linear);
                }
                glides.by.remove(&key);
                return true;
            }
            let Some(t) = shown else { return false };
            match axis {
                Axis::X => t.x,
                Axis::Y => t.y,
                Axis::ScaleX => t.scale_x,
                _ => t.scale_y,
            }
        }
    };
    let from = glides.get(a.instance, axis).unwrap_or(from);
    let from = if from.is_finite() { from } else { to };
    glides.by.insert(
        key,
        Glide {
            from,
            to,
            t: 0.0,
            keep,
        },
    );
    true
}

/// The instances of `cue` (its places in `active`), in the order they
/// started, those fading out included: an instance is named by its anchor
/// (`OutsideNow::anchor`), which doesn't change as others stop.
fn instances(active: &[ActiveCue], cue: CueId) -> Vec<usize> {
    (0..active.len())
        .filter(|i| active[*i].cue_id == cue)
        .collect()
}

/// The shared time an instance's own time was 0 (as the heartbeat has it).
fn anchor_of(a: &ActiveCue, now: f64) -> f64 {
    a.anchor.unwrap_or(now - a.elapsed)
}

impl Engine {
    /// Move every playing instance of `cue` to `to` (see `put`). `keep`:
    /// hold it there until the instance ends, as the stored cue was not
    /// changed. How many instances show it. A follower's are moved only by
    /// the primary's heartbeat (`outside_follow`), so here nothing.
    pub fn set_from_outside(
        &mut self,
        cue: CueId,
        target: ValueTarget,
        to: f32,
        keep: bool,
    ) -> usize {
        if self.net.mode == NetMode::Follower || !to.is_finite() {
            return 0;
        }
        let mut reached = 0;
        for a in self.active.iter_mut().filter(|a| a.cue_id == cue) {
            let mut shown = false;
            for &axis in axes(target) {
                if put(a, &mut self.outside, axis, to, keep) {
                    shown = true;
                    self.outside
                        .told
                        .insert((a.instance, axis), Told { to, keep, age: 0.0 });
                }
            }
            reached += usize::from(shown);
        }
        reached
    }

    /// The value a playing instance of `cue` was last set to from outside
    /// and holds (Show mode), if any: what a relative change starts from.
    pub fn held_from_outside(&self, cue: CueId, target: ValueTarget) -> Option<f32> {
        let axis = *axes(target).first()?;
        self.active
            .iter()
            .filter(|a| a.cue_id == cue)
            .find_map(|a| {
                self.outside
                    .told
                    .get(&(a.instance, axis))
                    .filter(|t| t.keep)
            })
            .map(|t| t.to)
    }

    /// The followers have the primary's show (`true`), or not yet: a value
    /// set without holding is told until they have (the app's, each time it
    /// compares the followers' show with its own).
    pub fn outside_delivered(&mut self, delivered: bool) {
        self.outside.delivery = if delivered {
            Delivery::Delivered
        } else {
            Delivery::Waiting
        };
    }

    /// What was set from outside, for the followers: by cue and instance (its
    /// anchor at shared time `now`, and its place among the cue's), sorted, so
    /// the same values compare equal.
    pub fn outside_now(&self, now: f64) -> Vec<OutsideNow> {
        let mut v: Vec<(Axis, OutsideNow)> = Vec::new();
        for (&(instance, axis), t) in &self.outside.told {
            let Some(a) = self.active.iter().find(|a| a.instance == instance) else {
                continue;
            };
            let Some(nth) = instances(&self.active, a.cue_id)
                .iter()
                .position(|i| self.active[*i].instance == instance)
            else {
                continue;
            };
            v.push((
                axis,
                OutsideNow {
                    cue: a.cue_id,
                    nth: nth as u32,
                    anchor: Some(anchor_of(a, now)).filter(|v| v.is_finite()),
                    target: target_of(axis),
                    to: t.to,
                    keep: t.keep,
                },
            ));
        }
        v.sort_by_key(|(axis, o)| (o.cue, o.nth, *axis));
        v.into_iter().map(|(_, o)| o).collect()
    }

    /// A summary of what is told, to send a heartbeat as soon as it changes.
    /// 0 when nothing is told: a primary that never had a value set sends none.
    pub fn outside_mark(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        if self.outside.told.is_empty() {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut told: Vec<_> = self
            .outside
            .told
            .iter()
            .map(|(k, t)| (*k, t.to.to_bits(), t.keep))
            .collect();
        told.sort();
        told.hash(&mut h);
        h.finish()
    }

    /// The instance of this computer a value the primary told is for: the
    /// one whose anchor is the primary's (within `SAME_INSTANCE`), else, from
    /// a NewQ that sends no anchor, the `nth`.
    /// `sent`: the shared time the primary told it. A paused instance's
    /// anchor moves on with the time it stands, here as there, so the
    /// primary's is moved on by the time since it told.
    fn told_instance(&self, o: &OutsideNow, now: f64, sent: f64) -> Option<usize> {
        let mine = instances(&self.active, o.cue);
        let since = if sent.is_finite() {
            (now - sent).max(0.0)
        } else {
            0.0
        };
        match o.anchor.filter(|a| a.is_finite()) {
            Some(theirs) => mine
                .into_iter()
                .map(|i| {
                    let a = &self.active[i];
                    let theirs = if self.paused || a.hold {
                        theirs + since
                    } else {
                        theirs
                    };
                    (i, (anchor_of(a, now) - theirs).abs())
                })
                .filter(|(_, d)| *d <= SAME_INSTANCE)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i),
            None => mine.get(o.nth as usize).copied(),
        }
    }

    /// A follower: take the values the primary says were set from outside
    /// (`values`, all of them, at shared time `now`), each glided to here by
    /// this computer's own clock (R21); a computer that joins late has them
    /// too. A value the primary no longer tells is let go once this
    /// computer's show says it too, or after `MISSED_FOR`; never on an
    /// instance fading out (its value goes with it). Not a correction:
    /// nothing differed, so none is counted.
    pub fn outside_follow(&mut self, show: &Show, values: &[OutsideNow], now: f64, sent: f64) {
        if values.is_empty() && self.outside.heard.is_empty() {
            return;
        }
        let mut seen = Vec::new();
        for o in values {
            let [axis] = axes(o.target) else { continue };
            if !o.to.is_finite() {
                continue;
            }
            let Some(i) = self.told_instance(o, now, sent) else {
                continue;
            };
            let key = (self.active[i].instance, *axis);
            seen.push(key);
            if let Some(h) = self.outside.heard.get_mut(&key) {
                h.missing_since = None;
                if h.to == o.to && h.keep == o.keep {
                    continue;
                }
            }
            // Held here whatever the primary does: this computer's show may
            // not have the changed cue yet.
            put(&mut self.active[i], &mut self.outside, *axis, o.to, true);
            self.outside.heard.insert(
                key,
                Heard {
                    to: o.to,
                    keep: o.keep,
                    missing_since: None,
                },
            );
        }
        let mut gone = Vec::new();
        for (key, h) in &mut self.outside.heard {
            if seen.contains(key) {
                continue;
            }
            let since = *h.missing_since.get_or_insert(now);
            let Some(a) = self.active.iter().find(|a| a.instance == key.0) else {
                continue;
            };
            if a.stopping {
                continue;
            }
            let stored = show
                .cue(a.cue_id)
                .and_then(|c| c.kind.media())
                .map(|m| target_of(key.1).stored(m));
            let says_it = stored.is_some_and(|v| (v - h.to).abs() < 1e-4);
            // A held one goes only once it has been missing a while (a
            // message can come late, or a paused instance not be matched).
            if (!h.keep && says_it) || now - since >= MISSED_FOR {
                gone.push(*key);
            }
        }
        for key in gone {
            self.outside.heard.remove(&key);
            if let Some(g) = self.outside.by.get_mut(&key) {
                g.keep = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glide_goes_from_where_it_was_to_where_it_is_told_in_its_time() {
        let mut g = Glides::default();
        g.by.insert(
            (1, Axis::Opacity),
            Glide {
                from: 0.0,
                to: 1.0,
                t: 0.0,
                keep: false,
            },
        );
        let mut last = 0.0;
        let mut seen = Vec::new();
        for _ in 0..4 {
            g.step(GLIDE / 5.0, &[1]);
            let v = g.opacity(1).unwrap();
            assert!(v > last && v < 1.0, "{v} after {last}");
            last = v;
            seen.push(v);
        }
        // No step bigger than a fifth of the way.
        assert!(
            seen.windows(2).all(|w| w[1] - w[0] <= 0.2 + 1e-4),
            "{seen:?}"
        );
        g.step(GLIDE, &[1]);
        assert_eq!(
            g.opacity(1),
            None,
            "let go once there: the stored cue says the same"
        );
    }

    #[test]
    fn a_kept_glide_holds_and_one_whose_cue_ended_goes() {
        let mut g = Glides::default();
        g.by.insert(
            (1, Axis::Level),
            Glide {
                from: 0.0,
                to: -20.0,
                t: 0.0,
                keep: true,
            },
        );
        for _ in 0..100 {
            g.step(0.02, &[1]);
        }
        assert_eq!(g.level(1), Some(-20.0));
        assert!(!g.moving());
        g.step(0.02, &[]);
        assert_eq!(g.level(1), None);
    }

    #[test]
    fn a_time_that_isnt_one_moves_nothing() {
        let mut g = Glides::default();
        g.by.insert(
            (1, Axis::X),
            Glide {
                from: 0.0,
                to: 1.0,
                t: 0.0,
                keep: false,
            },
        );
        g.step(f64::NAN, &[1]);
        g.step(-1.0, &[1]);
        assert_eq!(g.geometry(1, LayerTransform::default()).x, 0.0);
    }

    #[test]
    fn a_value_set_without_holding_is_told_for_a_while_and_a_held_one_until_its_cue_ends() {
        let mut g = Glides::default();
        g.told.insert(
            (1, Axis::Opacity),
            Told {
                to: 0.5,
                keep: false,
                age: 0.0,
            },
        );
        g.told.insert(
            (1, Axis::X),
            Told {
                to: 0.1,
                keep: true,
                age: 0.0,
            },
        );
        g.step(LINGER / 2.0, &[1]);
        assert_eq!(g.told.len(), 2);
        g.step(LINGER, &[1]);
        assert_eq!(g.told.len(), 1, "the edit reached the followers by now");
        g.step(0.1, &[]);
        assert!(g.is_empty());
    }
}
