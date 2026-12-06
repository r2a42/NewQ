//! Values set from outside (an OSC message, a MIDI fader) on a cue that is
//! playing: each playing instance glides to the new value over `GLIDE`, so a
//! fader moved in steps makes no zipper noise in a sound and no jumps in a
//! picture. The tick asks `level`, `opacity` and `geometry` for each instance.
//!
//! A glide that `keeps` (the stored cue was not changed: Show mode) holds its
//! value until the instance ends; one that doesn't is let go when it gets
//! there, since the stored cue then says the same.

use super::{ActiveKind, Engine};
use crate::show::{CueId, LayerTransform, ValueTarget};
use std::collections::HashMap;

/// How long a playing cue takes to get to a value set from outside. 50 ms is
/// below what an eye or ear takes as a lag (a fader on a desk is read at 20 to
/// 100 times a second, so its steps run into each other), and long enough
/// that a level step is a short ramp, not a click: it spans a few of the
/// audio device's buffers and two or three frames of a picture.
pub const GLIDE: f64 = 0.05;

/// Which of a playing cue's values: `Scale` is set as both of its axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

/// The glides of every playing instance, by instance.
#[derive(Default)]
pub struct Glides {
    by: HashMap<(u64, Axis), Glide>,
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
    }

    pub(super) fn is_empty(&self) -> bool {
        self.by.is_empty()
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

    /// Whether any is still on its way. (The main loop needs no telling: a
    /// glide is on a playing cue, which keeps it ticking.)
    #[cfg(test)]
    fn moving(&self) -> bool {
        self.by.values().any(|g| !g.done())
    }
}

impl Engine {
    /// Glide every playing instance of `cue` to `to` (`GLIDE`), from where it
    /// is now. `keep`: hold it there until the instance ends, as the stored
    /// cue was not changed. How many instances it reached.
    pub fn set_from_outside(
        &mut self,
        cue: CueId,
        target: ValueTarget,
        to: f32,
        keep: bool,
    ) -> usize {
        let mut reached = 0;
        for a in self
            .active
            .iter()
            .filter(|a| a.cue_id == cue && !a.stopping)
        {
            reached += 1;
            let shown = match &a.kind {
                ActiveKind::Video(v) => Some(v.transform),
                ActiveKind::Image(i) => Some(i.transform),
                _ => None,
            };
            for &axis in axes(target) {
                let now = self.outside.get(a.instance, axis).or(match axis {
                    Axis::Level => Some(a.volume.value),
                    Axis::Opacity => Some(a.opacity.value),
                    Axis::X => shown.map(|t| t.x),
                    Axis::Y => shown.map(|t| t.y),
                    Axis::ScaleX => shown.map(|t| t.scale_x),
                    Axis::ScaleY => shown.map(|t| t.scale_y),
                });
                let Some(from) = now.filter(|v| v.is_finite()) else {
                    continue;
                };
                self.outside.by.insert(
                    (a.instance, axis),
                    Glide {
                        from,
                        to,
                        t: 0.0,
                        keep,
                    },
                );
            }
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
            .find_map(|a| self.outside.by.get(&(a.instance, axis)).filter(|g| g.keep))
            .map(|g| g.to)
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
}
